use super::*;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    op_id: Option<String>,
    text: Option<String>,
    to: Option<Vec<Option<String>>>,
    reply_to: Option<i64>,
    images: Option<Vec<Image>>,
}

#[derive(Serialize)]
pub(in crate::gateway::crew_threads) struct Posted {
    pub(in crate::gateway::crew_threads) item: Item,
    pub(in crate::gateway::crew_threads) turn: TurnView,
}

pub(in super::super) fn post(
    db: &mut Handle,
    account: &[u8],
    raw: &[u8],
    home: &std::path::Path,
    thread_id: &str,
) -> Result<Posted, Failure> {
    let id = text_param(thread_id);
    transaction(db, true, |db| {
        if integer_query(db, b"SELECT EXISTS(SELECT 1 FROM users WHERE incarnation=? AND role='owner' AND disabled=0)", &[account]).map_err(|_| crew_failure())? != Some(1) {
            return Err(NOT_FOUND);
        }
        let node = local_node(db)?;
        let thread = local_thread(db, account, &id, &node)?;
        let input: Input = serde_json::from_slice::<Option<Input>>(raw)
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
        let mut images = input.images.unwrap_or_default();
        use worker::conversation::{blobs, prompt};
        if (text.trim().is_empty() && images.is_empty())
            || text.len() > 64 << 10
            || op_id.is_empty()
            || op_id.len() > 256
            || op_id.trim() != op_id
            || op_id.contains(':')
            || reply_to < 0
            || images.len() > prompt::MAX_IMAGES
        {
            return Err(INVALID);
        }
        let dir = blob_dir(home, thread_id)?;
        for image in &mut images {
            image.sha = blobs::sha(&image.sha).ok_or(INVALID)?;
            if image.width < 0
                || image.height < 0
                || image.mime.len() > 128
                || !dir
                    .join("blobs")
                    .join(&image.sha)
                    .symlink_metadata()
                    .is_ok_and(|info| info.is_file())
            {
                return Err(INVALID);
            }
            image.name = prompt::image_name(&image.name);
        }
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "<[Image]>::is_empty")]
            images: &'a [Image],
            text: &'a str,
        }
        let body = saved_sessions::escape_json(
            &serde_json::to_string(&Body {
                images: &images,
                text: &text,
            })
            .map_err(|_| crew_failure())?,
        );
        if body.len() > 64 << 10 {
            return Err(INVALID);
        }
        let op = text_param(&op_id);
        adopt(db, account, &id, &text_param(&node), &thread)?;
        let previous = rows(
            db,
            &format!("{ITEM} AND op_id=?"),
            &[account, &id, &op],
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
            return posted(db, account, &id, item);
        }
        if thread.archived_ms != 0 {
            return Err(CONFLICT);
        }
        let reply = if reply_to > 0 {
            Some(
                rows(
                    db,
                    &format!("{ITEM} AND seq=?"),
                    &[account, &id, &integer(reply_to)],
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
            active_member(db, account, &id, target)?;
        }
        let agent = match to.as_slice() {
            [agent] => agent.clone(),
            [] => match reply.filter(|item| item.author_kind == "agent") {
                Some(item) => item.author_id,
                None => rows(db, "SELECT i.author_id FROM crew_items i WHERE i.account=?1 AND i.thread_id=?2 AND i.kind='question'
                    AND i.op_id IN (SELECT 'question:'||t.id FROM crew_turns t WHERE t.account=?1 AND t.thread_id=?2
                    AND json_extract(t.execution,'$.status')='needs_you') ORDER BY i.seq DESC LIMIT 1",
                    &[account, &id], 1, db_string)?.pop().unwrap_or(thread.lead),
            },
            _ => return Err(INVALID),
        };
        active_member(db, account, &id, &agent)?;
        let seq = integer(
            high_water(db, account, &id)?
                .checked_add(1)
                .ok_or(CONFLICT)?,
        );
        let item_id = new_id()?;
        mutate(db, &[b"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,targets,reply_to,op_id)
            VALUES(?,?,?,?,?,'owner','message',?,?,?,?)", &id, &seq, &text_param(&item_id), account,
            &integer(now_ms()?), &text_param(&body), &json_param(&to)?, &integer(reply_to), &op])?;
        enqueue(
            db,
            account,
            &id,
            &text_param(&format!("route:{item_id}")),
            &text_param(&agent),
            &seq,
            None,
        )?;
        let item = rows(
            db,
            &format!("{ITEM} AND op_id=?"),
            &[account, &id, &op],
            11,
            scan_item,
        )?
        .pop()
        .ok_or_else(crew_failure)?;
        posted(db, account, &id, item)
    })
}

fn posted(db: &mut Handle, account: &[u8], thread: &[u8], item: Item) -> Result<Posted, Failure> {
    let turn = rows(
        db,
        &format!("{TURN} AND id=?"),
        &[account, thread, &text_param(&format!("route:{}", item.id))],
        4,
        scan_turn,
    )?
    .pop()
    .ok_or(NOT_FOUND)?;
    Ok(Posted {
        item,
        turn: turn.view(),
    })
}

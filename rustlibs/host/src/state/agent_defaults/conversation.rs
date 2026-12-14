use super::*;
use crate::state::scan_bound_rows;
use browser_auth::{db_string, text_param};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

const UNAVAILABLE: Failure = (404, "conversation unavailable");
const HISTORY_ERROR: Failure = (500, "conversation history unavailable");
const SNAPSHOT_BYTES: usize = 4 << 20;
const INITIAL_BYTES: usize = 256 << 10;
const PAGE_BYTES: usize = 1 << 20;

pub(super) fn path_id(path: &str) -> Option<&str> {
    saved_sessions::detail_path(path.strip_suffix("/conversation")?)
}

pub(super) fn read(
    db: &mut Handle,
    hash: &[u8],
    id: &str,
    query: &[(String, String)],
    request: &Request,
) -> Result<Reply, Failure> {
    transaction(db, false, |db| {
        let viewer = browser_auth::authenticate(db, hash, now_ms()?)
            .map_err(|_| LOGIN)?
            .ok_or(LOGIN)?;
        let id = percent_encoding::percent_decode_str(id)
            .decode_utf8()
            .map_err(|_| UNAVAILABLE)?;
        let info = saved_sessions::lookup(db, &id, false, "")?.ok_or(UNAVAILABLE)?;
        if !info.readable(&viewer) {
            return Err((404, "session not found"));
        }
        let argument = |key| {
            query
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
                .unwrap_or_default()
        };
        let node = argument("node");
        if !node.is_empty() && node != info.node_id {
            return Err((400, "session belongs to another node"));
        }
        if info.archived_at.is_some() {
            return archive_unavailable(db);
        }
        if info.transport != "acp" {
            return Err(UNAVAILABLE);
        }
        if argument("stream") == "1"
            || request
                .headers()
                .iter()
                .find(|h| h.field.equiv("Accept"))
                .is_some_and(|h| h.value.as_str().contains("text/event-stream"))
        {
            return Err((501, "conversation streaming unavailable"));
        }
        page(
            db,
            &id,
            cursor(argument("since")),
            cursor(argument("before")),
        )
    })
}

fn archive_unavailable(db: &mut Handle) -> Result<Reply, Failure> {
    let mut reply = error(503, "archive unavailable");
    bound_rows(db, DB_PREPARE, b"SELECT coalesce((SELECT name FROM mesh_nodes WHERE node_id=main AND name<>''),main) FROM (SELECT coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),'') AS main)", &[], 1, |row| {
        let name = db_string(row)?;
        if !name.chars().any(char::is_control) {
            if let Ok(header) = Header::from_bytes("X-Agentpack-Archive-Main", name.as_bytes()) {
                reply.add_header(header);
            }
        }
        Ok(())
    }).map_err(|_| (503, "archive unavailable"))?;
    Ok(reply)
}

fn cursor(value: &str) -> i64 {
    // strconv.ParseInt returns the saturated value on decimal overflow.
    match value.parse::<i64>() {
        Ok(value) => value.max(0),
        Err(err)
            if *err.kind() == std::num::IntErrorKind::PosOverflow
                && value
                    .trim_start_matches('+')
                    .bytes()
                    .all(|byte| byte.is_ascii_digit()) =>
        {
            i64::MAX
        }
        _ => 0,
    }
}

fn page(db: &mut Handle, id: &str, since: i64, before: i64) -> Result<Reply, Failure> {
    let id = text_param(id);
    let mut metadata = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT last_seq,conversation_truncated FROM sessions WHERE id=?",
        &[&id],
        2,
        |row| {
            metadata = Some((take_integer(row)?, sqlite_bool(row)?));
            Ok(())
        },
    )
    .map_err(|_| HISTORY_ERROR)?;
    let (last_seq, recorded_loss) = metadata.ok_or(HISTORY_ERROR)?;
    let mut truncated = before == 0 && recorded_loss;
    let budget = if before > 0 {
        PAGE_BYTES
    } else if since == 0 {
        INITIAL_BYTES
    } else {
        SNAPSHOT_BYTES
    };
    let upper = if before > 0 {
        before
    } else {
        last_seq.wrapping_add(1)
    };
    let mut used = 0;
    let mut lines = Vec::new();
    scan_bound_rows(db, DB_PREPARE,
        b"SELECT seq,length(CAST(body AS BLOB)), CASE WHEN length(CAST(body AS BLOB))<=? THEN body ELSE '' END
          FROM conversation_events WHERE session_id=? AND seq>? AND seq<? ORDER BY seq DESC",
        &[&integer(SNAPSHOT_BYTES as i64), &id, &integer(since), &integer(upper)], 3,
        SNAPSHOT_BYTES + 32, |row| {
            let seq = take_integer(row)?;
            let size = usize::try_from(take_integer(row)?).map_err(|_| "invalid event size")?;
            let size = size.saturating_add(1);
            // Go keeps a single large event readable so it can still act as a cursor.
            if size > budget.saturating_sub(used) && !(lines.is_empty() && size <= SNAPSHOT_BYTES) {
                truncated = true;
                return Ok(false);
            }
            let body = db_string(row)?;
            let mut entry: Entry = serde_json::from_str(&body).map_err(|_| "invalid stored conversation entry")?;
            if seq == 0 || seq > last_seq || entry.seq != seq {
                return Err("invalid stored conversation sequence".into());
            }
            entry.payload = entry.payload.map(|payload| compact_payload(payload.get())).transpose()?;
            let line = serde_json::to_string(&entry).map_err(|_| "invalid stored conversation entry")?;
            lines.push(saved_sessions::escape_json(&line));
            used += size;
            Ok(true)
        }).map_err(|_| HISTORY_ERROR)?;
    let mut output = Vec::with_capacity(used);
    for line in lines.into_iter().rev() {
        output.extend(line.bytes());
        output.push(b'\n');
    }
    let mut reply = add(
        Response::from_data(output),
        "Content-Type",
        "application/x-ndjson",
    );
    if truncated {
        reply = add(reply, "X-Agentpack-Truncated", "true");
    }
    Ok(reply)
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Entry {
    seq: i64,
    ts: i64,
    kind: String,
    payload: Option<Box<RawValue>>,
}

fn compact_payload(payload: &str) -> Result<Box<RawValue>, String> {
    let mut quoted = false;
    let mut escaped = false;
    let mut compact = payload.to_owned();
    // Payload is validated JSON. Preserve number spelling, object order and string escapes.
    compact.retain(|character| {
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            true
        } else {
            quoted = character == '"';
            !matches!(character, ' ' | '\t' | '\r' | '\n')
        }
    });
    RawValue::from_string(compact).map_err(|_| "invalid stored conversation payload".into())
}

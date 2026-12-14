use super::*;
use crate::state::{open_plain_read_only, scan_bound_rows};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::path::Path;

const UNAVAILABLE: Failure = (404, "conversation unavailable");
const ARCHIVE_ERROR: Failure = (503, "archive unavailable");
const HISTORY_ERROR: Failure = (500, "conversation history unavailable");
const SNAPSHOT_BYTES: usize = 4 << 20;
const INITIAL_BYTES: usize = 256 << 10;
const PAGE_BYTES: usize = 1 << 20;

pub(super) struct ArchiveSource<'a> {
    pub(super) home: &'a Path,
    pub(super) library: &'a libraries::VerifiedLibrary,
}

struct Page {
    since: i64,
    before: i64,
    stream: bool,
}

pub(super) fn path_id(path: &str) -> Option<&str> {
    saved_sessions::detail_path(path.strip_suffix("/conversation")?)
}

pub(super) fn read(
    db: &mut Handle,
    hash: &[u8],
    id: &str,
    query: &[(String, String)],
    request: &Request,
    archive: &ArchiveSource,
) -> Result<Reply, Failure> {
    transaction(db, false, |db| {
        let id = percent_encoding::percent_decode_str(id)
            .decode_utf8()
            .map_err(|_| UNAVAILABLE)?;
        let info = readable_session(db, hash, &id)?;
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
        let header = |name| {
            request
                .headers()
                .iter()
                .find(|h| h.field.equiv(name))
                .map(|h| h.value.as_str())
                .unwrap_or_default()
        };
        let stream = argument("stream") == "1" || header("Accept").contains("text/event-stream");
        let mut since = cursor(argument("since"));
        if stream {
            since = since.max(cursor(header("Last-Event-ID"))).min(i64::MAX - 1);
        }
        let span = Page {
            since,
            before: cursor(argument("before")),
            stream,
        };
        let id = text_param(&id);
        if info.archived_at.is_some() {
            return archived_page(db, &id, &span, archive);
        }
        if info.transport != "acp" {
            return Err(UNAVAILABLE);
        }
        if stream {
            return Err((501, "conversation streaming unavailable"));
        }
        let metadata = conversation_metadata(db, &id)?;
        page(db, &id, &span, metadata)
    })
}

pub(super) fn readable_session(
    db: &mut Handle,
    hash: &[u8],
    id: &str,
) -> Result<saved_sessions::SessionRow, Failure> {
    let viewer = browser_auth::authenticate(db, hash, now_ms()?)
        .map_err(|_| LOGIN)?
        .ok_or(LOGIN)?;
    let info = saved_sessions::lookup(db, id, false, "")?.ok_or(UNAVAILABLE)?;
    if !info.readable(&viewer) {
        return Err((404, "session not found"));
    }
    Ok(info)
}

fn archived_page(
    db: &mut Handle,
    id: &[u8],
    span: &Page,
    archive: &ArchiveSource,
) -> Result<Reply, Failure> {
    let mut role = None;
    bound_rows(db, DB_PREPARE, b"SELECT coalesce((SELECT name FROM mesh_nodes WHERE node_id=main AND name<>''),main),
        main<>'' AND main=node_id AND main=coalesce((SELECT value FROM mesh_settings WHERE key='archive_node'),'')
        FROM (SELECT node_id,coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),'') AS main FROM local_node WHERE id=1)",
        &[], 2, |row| {
            role = Some((db_string(row)?, sqlite_bool(row)?));
            Ok(())
        }).map_err(|_| ARCHIVE_ERROR)?;
    let (main_name, local_ready) = role.ok_or(ARCHIVE_ERROR)?;
    let mut reply = if local_ready {
        read_local_archive(db, id, span, archive)
            .unwrap_or_else(|_| error(ARCHIVE_ERROR.0, ARCHIVE_ERROR.1))
    } else {
        error(ARCHIVE_ERROR.0, ARCHIVE_ERROR.1)
    };
    if !main_name.chars().any(char::is_control) {
        if let Ok(header) = Header::from_bytes("X-Agentpack-Archive-Main", main_name.as_bytes()) {
            reply.add_header(header);
        }
    }
    Ok(reply)
}

fn read_local_archive(
    db: &mut Handle,
    id: &[u8],
    span: &Page,
    source: &ArchiveSource,
) -> Result<Reply, Failure> {
    // The Go gateway owns archive edit reconciliation and late-event migration.
    let pending = integer_query(db, b"SELECT EXISTS(SELECT 1 FROM conversation_events WHERE session_id=?)
        OR EXISTS(SELECT 1 FROM archive_edits a JOIN sessions s ON s.id=json_extract(a.edit,'$.session') WHERE s.archived_at>0)", &[id]).map_err(|_| ARCHIVE_ERROR)?;
    if pending != Some(0) {
        return Err(ARCHIVE_ERROR);
    }
    let path = std::path::absolute(source.home.join("archive.db")).map_err(|_| ARCHIVE_ERROR)?;
    if !path
        .symlink_metadata()
        .map_err(|_| ARCHIVE_ERROR)?
        .is_file()
        || cfg!(windows) && path.to_str().is_none()
    {
        return Err(ARCHIVE_ERROR);
    }
    let metadata = conversation_metadata(db, id).map_err(|_| ARCHIVE_ERROR)?;
    let mut archive = open_plain_read_only(source.library, &path).map_err(|_| ARCHIVE_ERROR)?;
    exec(&mut archive, &[b"BEGIN"]).map_err(|_| ARCHIVE_ERROR)?;
    let highest = integer_query(
        &mut archive,
        b"SELECT coalesce(max(seq),0) FROM conversation_events WHERE session_id=?",
        &[id],
    )
    .map_err(|_| ARCHIVE_ERROR)?;
    if highest != Some(metadata.0) || metadata.0 == 0 {
        return Err(ARCHIVE_ERROR);
    }
    let reply = page(&mut archive, id, span, metadata).map_err(|_| ARCHIVE_ERROR)?;
    exec(&mut archive, &[b"COMMIT"]).map_err(|_| ARCHIVE_ERROR)?;
    Ok(reply)
}

pub(super) fn cursor(value: &str) -> i64 {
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

fn conversation_metadata(db: &mut Handle, id: &[u8]) -> Result<(i64, bool), Failure> {
    let mut metadata = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT last_seq,conversation_truncated FROM sessions WHERE id=?",
        &[id],
        2,
        |row| {
            metadata = Some((take_integer(row)?, sqlite_bool(row)?));
            Ok(())
        },
    )
    .map_err(|_| HISTORY_ERROR)?;
    metadata.ok_or(HISTORY_ERROR)
}

fn page(
    db: &mut Handle,
    id: &[u8],
    span: &Page,
    (last_seq, recorded_loss): (i64, bool),
) -> Result<Reply, Failure> {
    let (mut output, truncated, _, _) = render_page(db, id, span, (last_seq, recorded_loss), None)?;
    if span.stream && truncated {
        output.extend(b"event: truncated\n\n");
    }
    let mime = if span.stream {
        "text/event-stream"
    } else {
        "application/x-ndjson"
    };
    let mut reply = add(Response::from_data(output), "Content-Type", mime);
    if truncated {
        reply = add(reply, "X-Agentpack-Truncated", "true");
    }
    Ok(reply)
}

#[cfg(target_os = "linux")]
pub(super) fn live_page(
    db: &mut Handle,
    id: &str,
    since: i64,
    multiplexed: bool,
) -> Result<(Vec<u8>, bool, i64, bool), Failure> {
    let parameter = text_param(id);
    let metadata = conversation_metadata(db, &parameter)?;
    render_page(
        db,
        &parameter,
        &Page {
            since,
            before: 0,
            stream: true,
        },
        metadata,
        multiplexed.then_some(id),
    )
}

fn render_page(
    db: &mut Handle,
    id: &[u8],
    span: &Page,
    (last_seq, recorded_loss): (i64, bool),
    event_session: Option<&str>,
) -> Result<(Vec<u8>, bool, i64, bool), Failure> {
    let Page {
        since,
        before,
        stream,
    } = *span;
    let mut budget_cut = false;
    let truncated = before == 0 && recorded_loss;
    let budget = if before > 0 {
        PAGE_BYTES
    } else if since == 0 && !stream {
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
        &[&integer(SNAPSHOT_BYTES as i64), id, &integer(since), &integer(upper)], 3,
        SNAPSHOT_BYTES + 32, |row| {
            let seq = take_integer(row)?;
            let size = usize::try_from(take_integer(row)?).map_err(|_| "invalid event size")?;
            let size = size.saturating_add(1);
            // Go keeps a single large event readable so it can still act as a cursor.
            if size > budget.saturating_sub(used) && !(!stream && lines.is_empty() && size <= SNAPSHOT_BYTES) {
                budget_cut = true;
                return Ok(false);
            }
            let body = db_string(row)?;
            let mut entry: Entry = serde_json::from_str(&body).map_err(|_| "invalid stored conversation entry")?;
            if seq == 0 || seq > last_seq || entry.seq != seq {
                return Err("invalid stored conversation sequence".into());
            }
            entry.payload = entry.payload.map(|payload| compact_payload(payload.get())).transpose()?;
            let line = serde_json::to_string(&entry).map_err(|_| "invalid stored conversation entry")?;
            lines.push((seq, saved_sessions::escape_json(&line)));
            used += size;
            Ok(true)
        }).map_err(|_| HISTORY_ERROR)?;
    let cursor = lines.first().map_or(since, |(seq, _)| *seq);
    let mut output = Vec::with_capacity(used);
    for (seq, line) in lines.into_iter().rev() {
        if let Some(session) = event_session {
            output.extend(format!("id: {session}:{seq}\nevent: conversation\ndata: ").bytes());
        } else if stream {
            output.extend(format!("id: {seq}\ndata: ").bytes());
        }
        output.extend(line.bytes());
        output.push(b'\n');
        if stream {
            output.push(b'\n');
        }
    }
    Ok((output, truncated || budget_cut, cursor, budget_cut))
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

use super::*;
use crate::state::{open_plain_read_only, scan_bound_rows};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use worker::conversation::{blobs, controls};
use worker_conversation::WorkerRecord;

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

pub(super) fn read(
    db: &mut Handle,
    call: &Call,
    id: &str,
    query: &[(String, String)],
    request: &Request,
    archive: &ArchiveSource,
) -> Result<Reply, Failure> {
    transaction(db, false, |db| {
        let id = percent_encoding::percent_decode_str(id)
            .decode_utf8()
            .map_err(|_| UNAVAILABLE)?;
        let viewer = account(db, call)?;
        let info = readable_session(db, &viewer, &id)?;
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
        let metadata = conversation_metadata(db, &id)?;
        page(db, &id, &span, metadata)
    })
}

pub(super) fn readable_session(
    db: &mut Handle,
    viewer: &lifecycle::LocalAccount,
    id: &str,
) -> Result<saved_sessions::SessionRow, Failure> {
    let info = saved_sessions::lookup(db, id, false, "")?.ok_or(UNAVAILABLE)?;
    if !info.readable(viewer) {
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

const MISSING: Failure = (404, "session unavailable");
const NO_BLOB: Failure = (404, "blob not found");
const FORWARD: Failure = (502, "worker request failed");

fn session_id(call: &Call) -> Result<String, Failure> {
    let id = call.param("id")?;
    if !worker::valid_id(&id) {
        return Err(MISSING);
    }
    Ok(id)
}
fn local(db: &mut Handle, id: &str) -> Result<bool, Failure> {
    Ok(integer_query(
        db,
        b"SELECT node_id=(SELECT node_id FROM local_node WHERE id=1) FROM sessions WHERE id=?",
        &[&text_param(id)],
    )
    .map_err(|_| HISTORY_ERROR)?
        == Some(1))
}
fn writable(g: &mut Gateway, call: &Call, id: &str) -> Result<bool, Failure> {
    let viewer = account(g.db, call)?;
    let info = readable_session(g.db, &viewer, id)?;
    if call
        .arg("node")
        .is_some_and(|s| !s.is_empty() && s != info.node_id)
    {
        return Err((400, "session belongs to another node"));
    }
    if info.archived_at.is_some() {
        return Err((409, "archived"));
    }
    if info.transport != "acp" || !local(g.db, id)? {
        return Err(MISSING);
    }
    if !info.writable_by_account(
        &viewer.email,
        &viewer.incarnation,
        call.caller == Caller::Cli,
    ) {
        return Err((403, "read-only session"));
    }
    Ok(info.ended_at.is_some()
        || integer_query(
            g.db,
            b"SELECT conversation_state='starting' FROM sessions WHERE id=?",
            &[&text_param(id)],
        )
        .map_err(|_| HISTORY_ERROR)?
            == Some(1))
}
fn session_dir(home: &Path, id: &str) -> Result<PathBuf, Failure> {
    let mut path = lifecycle::private_network(home).map_err(|_| MISSING)?;
    for part in ["sessions", id] {
        path.push(part);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(&path)
                .map_err(|_| MISSING)?;
            crate::state::bootstrap::ensure_private_home(&path).map_err(|_| MISSING)?;
        }
        #[cfg(windows)]
        crate::platform::private_directory(&path).map_err(|_| MISSING)?;
    }
    Ok(path)
}
pub(super) fn blob(g: &mut Gateway, _: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let id = session_id(call)?;
    let viewer = account(g.db, call)?;
    let info = readable_session(g.db, &viewer, &id)?;
    if info.transport != "acp" {
        return Err(NO_BLOB);
    }
    let sha = blobs::sha(&call.param("sha")?).ok_or(NO_BLOB)?;
    let data = blobs::load(&g.archive.home.join("network/sessions").join(id), &sha);
    if call.route.pattern.ends_with("/held") {
        return Ok(json_response(format!("{{\"held\":{}}}\n", data.is_ok())));
    }
    data.map(blobs::response).map_err(|_| NO_BLOB)
}
pub(super) fn upload(g: &mut Gateway, req: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let id = session_id(call)?;
    writable(g, call, &id)?;
    let data = blobs::receive(req)?;
    if writable(g, call, &id)? {
        let dir = session_dir(g.archive.home, &id)?;
        let saved = blobs::save(g.db, &dir, &data)?;
        return Ok(json_response(format!("{saved}\n")));
    }
    forward(g, &id, req.method(), "/blobs", &data)
}
fn body(req: &mut Request) -> Result<Vec<u8>, Failure> {
    let mut data = Vec::new();
    let bad = (400, "invalid request");
    req.as_reader()
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| bad)?;
    if data.len() as u64 > BODY_LIMIT {
        return Err(bad);
    }
    Ok(data)
}
pub(super) fn config(g: &mut Gateway, req: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let id = session_id(call)?;
    let data = body(req)?;
    if !writable(g, call, &id)? {
        return forward(g, &id, req.method(), "/config", &data);
    }
    let p: Value = serde_json::from_slice(&data).map_err(|_| (400, "invalid request"))?;
    if !controls::valid_config(&p) {
        return Err((400, "valid key and value are required"));
    }
    let patch = serde_json::json!({(p["key"].as_str().unwrap()):p["value"]});
    let updated=integer_query(g.db,b"UPDATE sessions SET wanted_config=json_patch(wanted_config,?) WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND archived_at=0 AND (ended_at<>0 OR conversation_state='starting') RETURNING 1",&[&text_param(&patch.to_string()),&text_param(&id)]).map_err(|_|HISTORY_ERROR)?;
    if updated.is_none() {
        worker_conversation::authorize(g.db, &id, call.arg("node"), call, false)?;
        return forward(g, &id, req.method(), "/config", &data);
    }
    Ok(json_response("{\"accepted\":true}\n".into()))
}
pub(super) fn control(g: &mut Gateway, req: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let id = session_id(call)?;
    let data = body(req)?;
    worker_conversation::authorize(g.db, &id, call.arg("node"), call, false)?;
    let path = if call.route.worker.starts_with("/queue/") {
        let key = call.param("queueId")?;
        if key.is_empty()
            || key.len() > 128
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err((404, "not found"));
        }
        call.route.worker.replace("{queueId}", &key)
    } else {
        "/goal".to_string()
    };
    forward(g, &id, req.method(), &path, &data)
}
fn forward(
    g: &Gateway,
    id: &str,
    method: &Method,
    path: &str,
    data: &[u8],
) -> Result<Reply, Failure> {
    let worker = WorkerRecord::load(g.archive.home, id)?;
    let url = format!("http://{}/conversation{path}", worker.address);
    let token = format!("Bearer {}", worker.secret);
    let client = lifecycle::local_client(Duration::from_secs(30));
    let mut response = match method {
        Method::Delete => client.delete(url).header("Authorization", &token).call(),
        Method::Patch => client
            .patch(url)
            .header("Authorization", &token)
            .header("Content-Type", "application/json")
            .send(data),
        _ => client.post(url).header("Authorization", &token).send(data),
    }
    .map_err(|_| FORWARD)?;
    let status = response.status();
    if status.is_redirection() {
        return Err(FORWARD);
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(BODY_LIMIT)
        .read_to_vec()
        .map_err(|_| FORWARD)?;
    Ok(add(
        Response::from_data(body).with_status_code(status.as_u16()),
        "Content-Type",
        if status.is_success() {
            "application/json"
        } else {
            "text/plain; charset=utf-8"
        },
    ))
}

#[cfg(unix)]
fn linked_file(root: &Path, rel: &Path) -> io::Result<std::fs::File> {
    use nix::{
        fcntl::{openat, OFlag},
        sys::stat::Mode,
    };
    let mut parent = std::fs::File::open(root)?;
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    for part in rel.parent().unwrap().iter() {
        parent = openat(&parent, part, flags | OFlag::O_DIRECTORY, Mode::empty())?.into();
    }
    Ok(openat(parent, rel.file_name().unwrap(), flags, Mode::empty())?.into())
}
#[cfg(windows)]
fn linked_file(root: &Path, rel: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let mut path = root.to_path_buf();
    for part in rel.iter() {
        path.push(part);
        if path.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    std::fs::File::open(path)
}
pub(super) fn file(g: &mut Gateway, _: &mut Request, call: &Call) -> Result<Reply, Failure> {
    if !matches!(
        call.caller,
        Caller::Browser
            | Caller::Peer {
                forwarded: true,
                account: true
            }
    ) || !account(g.db, call)?.owner
    {
        return Err((403, "Only the gateway owner can open files from a chat."));
    }
    let id = session_id(call)?;
    let viewer = account(g.db, call)?;
    let info = readable_session(g.db, &viewer, &id)?;
    if info.transport != "acp" || !local(g.db, &id)? {
        return Err((404, "Chat unavailable on this machine."));
    }
    let raw = call.arg("path").unwrap_or_default();
    let path = Path::new(raw);
    if !path.is_absolute()
        || raw.contains('\0')
        || raw.contains("//")
        || raw.split(['/', '\\']).any(|s| matches!(s, "." | ".."))
        || !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("txt") || s.eq_ignore_ascii_case("md"))
    {
        return Err((400, "Choose an absolute Markdown or text file path."));
    }
    let missing = (
        404,
        "The file is unavailable on the chat’s machine. It may have moved or been removed.",
    );
    for dir in [
        PathBuf::from(info.directory),
        std::env::temp_dir(),
        PathBuf::from("/tmp"),
    ] {
        if !dir.is_absolute() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(&dir) else {
            continue;
        };
        if rel.file_name().is_none() || rel.iter().any(|c| c.to_string_lossy().starts_with('.')) {
            return Err(missing);
        }
        let file = linked_file(&dir, rel).map_err(|_| missing)?;
        let meta = file.metadata().map_err(|_| missing)?;
        const LIMIT: u64 = 2 << 20;
        if !meta.is_file() || meta.len() > LIMIT {
            return Err(missing);
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| missing)?;
        if bytes.len() as u64 > LIMIT {
            return Err(missing);
        }
        return Ok(add(
            add(
                Response::from_data(bytes),
                "Content-Type",
                "text/plain; charset=utf-8",
            ),
            "Cache-Control",
            "no-store",
        ));
    }
    Err(missing)
}

pub(super) fn stream(g: &mut Gateway, req: Request, call: &Call) {
    let header = |name| {
        req.headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map_or("", |h| h.value.as_str())
    };
    let live = call.arg("stream") == Some("1") || header("Accept").contains("text/event-stream");
    if !live || req.method() != &Method::Get || cursor(call.arg("before").unwrap_or_default()) > 0 {
        return conversation_page(g, req, call);
    }
    let since = cursor(call.arg("since").unwrap_or_default()).max(cursor(header("Last-Event-ID")));
    let (peer, hash) = (call.peer.clone(), call.hash);
    let auth = move |db: &mut Handle| -> Result<lifecycle::LocalAccount, Failure> {
        if let Some(peer) = &peer {
            return peer.account(db);
        }
        if let Some(hash) = &hash {
            let viewer = browser_auth::authenticate(db, hash, now_ms()?)
                .map_err(|_| LOGIN)?
                .ok_or(LOGIN)?;
            return Ok(lifecycle::LocalAccount {
                owner: viewer.owner,
                email: viewer.email,
                incarnation: viewer.incarnation,
            });
        }
        lifecycle::local_account(db)?.ok_or(LOGIN)
    };
    let prepare = (|| {
        let id = session_id(call)?;
        let viewer = account(g.db, call)?;
        let info = readable_session(g.db, &viewer, &id)?;
        if info.archived_at.is_some()
            || info.ended_at.is_some()
            || info.transport != "acp"
            || !local(g.db, &id)?
            || call
                .arg("node")
                .is_some_and(|s| !s.is_empty() && s != info.node_id)
        {
            return Err(UNAVAILABLE);
        }
        let worker = WorkerRecord::load(g.archive.home, &id)?;
        Ok((id, worker))
    })();
    let Ok((id, worker)) = prepare else {
        return conversation_page(g, req, call);
    };
    let home = g.archive.home.to_owned();
    std::thread::spawn(move || {
        let client = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .timeout_connect(Some(Duration::from_secs(3)))
                .timeout_recv_response(Some(Duration::from_secs(5)))
                .build(),
        );
        let source = client
            .get(format!(
                "http://{}/conversation?stream=1&since={since}",
                worker.address
            ))
            .header("Authorization", format!("Bearer {}", worker.secret))
            .call();
        let Ok(mut response) = source else {
            return http::respond(req, error(FORWARD.0, FORWARD.1));
        };
        if response.status().as_u16() != 200 {
            return http::respond(req, error(FORWARD.0, FORWARD.1));
        }
        let Ok(mut db) =
            libraries::load_pinned("db").and_then(|lib| crate::state::bootstrap::open(&home, &lib))
        else {
            return http::respond(req, error(HISTORY_ERROR.0, HISTORY_ERROR.1));
        };
        let _ = relay(req, response.body_mut().as_reader(), || {
            auth(&mut db)
                .and_then(|viewer| readable_session(&mut db, &viewer, &id))
                .is_ok_and(|s| s.archived_at.is_none() && s.ended_at.is_none())
        });
    });
}
fn relay(req: Request, mut input: impl Read, mut allowed: impl FnMut() -> bool) -> io::Result<()> {
    if !allowed() {
        http::respond(req, error(404, "session not found"));
        return Ok(());
    }
    let reply = add(
        Response::from_data(Vec::new()).with_chunked_threshold(0),
        "Content-Type",
        "text/event-stream",
    );
    let version = req.http_version().clone();
    let (mut trace, raw) = req.into_upgrade();
    let mut out = raw.into_writer();
    trace
        .prepare(secure_headers(reply, true))
        .raw_print(&mut out, version, &[], true, None)?;
    out.flush()?;
    let mut checked = Instant::now();
    let mut buf = [0; 16384];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if checked.elapsed() >= Duration::from_secs(1) {
            if !allowed() {
                break;
            }
            checked = Instant::now();
        }
        write!(out, "{n:x}\r\n")?;
        out.write_all(&buf[..n])?;
        out.write_all(b"\r\n")?;
        out.flush()?;
        trace.response_bytes += n as u64;
    }
    out.write_all(b"0\r\n\r\n")
}

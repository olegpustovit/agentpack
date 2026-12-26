use super::*;
use sha2::{Digest, Sha256};
use crate::gateway::integer_query;
use state::{db_string, scan_bound_rows, take_integer};
use std::fs::File;
use tiny_http::Header;

pub(in crate::gateway) const LIMIT: usize = 20 << 20;
const INVALID: &str = "could not store blob";
static UPLOAD: Mutex<()> = Mutex::new(());

pub(in crate::gateway) fn sha(input: &str) -> Option<String> {
    let input = input.trim();
    (input.len() == 64 && input.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| input.to_ascii_lowercase())
}
pub(in crate::gateway) fn mime(data: &[u8]) -> &'static str {
    match data {
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        _ if data.starts_with(b"\x89PNG\r\n\x1a\n") => "image/png",
        _ if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") => "image/gif",
        _ if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") => "image/webp",
        _ if data.starts_with(b"%PDF-") => "application/pdf",
        _ if !data.contains(&0) && std::str::from_utf8(data).is_ok() => "text/plain",
        _ => "application/octet-stream",
    }
}
pub(in crate::gateway) fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(in crate::gateway) fn load(dir: &Path, reference: &str) -> Result<Vec<u8>> {
    read(dir, reference, "")
}
/// Full tool output has its own names (`<sha>.out`), so it is never advertised to peers and
/// deleting it cannot touch an image or attachment.
pub(in crate::gateway) fn load_output(dir: &Path, sha: &str) -> Result<Vec<u8>> {
    read(dir, sha, ".out")
}
fn read(dir: &Path, reference: &str, suffix: &str) -> Result<Vec<u8>> {
    let id = sha(reference.strip_prefix("sha256:").unwrap_or(reference)).ok_or(INVALID)?;
    let root = dir.join("blobs");
    if !dir.symlink_metadata()?.is_dir() || !root.symlink_metadata()?.is_dir() {
        return Err(INVALID.into());
    }
    let path = root.join(format!("{id}{suffix}"));
    let info = path.symlink_metadata()?;
    if !info.is_file() || info.len() > LIMIT as u64 {
        return Err(INVALID.into());
    }
    let mut data = Vec::new();
    File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > LIMIT || digest(&data) != id {
        return Err("blob integrity mismatch".into());
    }
    Ok(data)
}

pub(in crate::gateway) fn response(data: Vec<u8>) -> Response<io::Cursor<Vec<u8>>> {
    let kind = mime(&data);
    let (kind, disposition) = if kind.starts_with("image/") {
        (kind, "inline")
    } else {
        ("application/octet-stream", "attachment")
    };
    let mut reply = Response::from_data(data);
    for (name, value) in [
        ("Content-Type", kind),
        ("X-Content-Type-Options", "nosniff"),
        ("Content-Disposition", disposition),
        ("Content-Security-Policy", "sandbox"),
    ] {
        reply.add_header(Header::from_bytes(name, value).unwrap());
    }
    reply
}
pub(in crate::gateway) fn store(dir: &Path, data: &[u8]) -> Result<String> {
    if data.is_empty() || data.len() > LIMIT || !dir.symlink_metadata()?.is_dir() {
        return Err(INVALID.into());
    }
    let id = digest(data);
    let root = private_root(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("blobs.lock"))?;
    lock.lock()?;
    let path = root.join(&id);
    if path.try_exists()? {
        load(dir, &id)?;
        return Ok(id);
    }
    // No per-chat attachment quota (owner requirement); each upload is still capped at LIMIT.
    let mut tmp = tempfile::NamedTempFile::new_in(&root)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    #[cfg(unix)]
    File::open(root)?.sync_all()?;
    Ok(id)
}
fn private_root(dir: &Path) -> Result<PathBuf> {
    let root = dir.join("blobs");
    private_dir(&root)?;
    Ok(root)
}
fn private_dir(dir: &Path) -> Result<()> {
    let mut options = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        options.mode(0o700);
    }
    options.recursive(true).create(dir)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(INVALID.into());
    }
    Ok(())
}
pub(in crate::gateway) fn store_output(dir: &Path, data: &[u8]) -> Result<String> {
    if data.len() > LIMIT || !dir.symlink_metadata()?.is_dir() {
        return Err(INVALID.into());
    }
    let id = digest(data);
    let root = private_root(dir)?;
    // No disk flush on the tool path: a file torn by a crash fails its hash and the preview stays.
    let mut tmp = tempfile::NamedTempFile::new_in(&root)?;
    tmp.write_all(data)?;
    tmp.persist(root.join(format!("{id}.out")))?;
    Ok(id)
}

/// Tool output a chat keeps in its events; more goes to a file.
const OUTPUT: usize = 2 << 10;
const OUTPUT_KEYS: [&str; 2] = ["rawOutput", "output"];

/// The text a finished call returned. Content of any other update can be the agent's input
/// (a plan, a helper's brief), and pictures, files and diffs are never output.
fn returned_text(kind: &str, payload: &Value) -> bool {
    kind == "tool_call_update"
        && payload.get("rawInput").is_none()
        && matches!(field(payload, "status"), "completed" | "failed")
}

fn text_block(block: &Value) -> bool {
    block["type"] == "content" && block["content"]["type"] == "text" && block["content"]["text"].is_string()
}

/// For a tool event whose output is over 2 KB: the payload with a preview and `fullOutput.size`,
/// and the full output as `{rawOutput, output, content}`. Everything else stays as it was.
pub(in crate::gateway) fn shorten(kind: &str, payload: &Value) -> Option<(Value, Vec<u8>)> {
    if !matches!(kind, "tool_call" | "tool_call_update") || payload.get("fullOutput").is_some() {
        return None;
    }
    let mut full = serde_json::Map::new();
    for key in OUTPUT_KEYS {
        if let Some(value) = payload.get(key) {
            full.insert(key.into(), value.clone());
        }
    }
    if returned_text(kind, payload) {
        let blocks: Vec<Value> = payload["content"].as_array().into_iter().flatten()
            .filter(|block| text_block(block)).cloned().collect();
        if !blocks.is_empty() {
            full.insert("content".into(), blocks.into());
        }
    }
    let parts = full.iter().map(|(key, value)| match value.as_array() {
        Some(blocks) if key == "content" => blocks.len(),
        _ => 1,
    }).sum::<usize>();
    let text = returned_text(kind, payload);
    let data = Value::Object(full).to_string().into_bytes();
    if data.len() <= OUTPUT {
        return None;
    }
    let mut budget = OUTPUT * 3 / 4;
    loop {
        let share = budget / parts;
        let mut short = payload.clone();
        let mut size = 0;
        for key in OUTPUT_KEYS {
            if let Some(value) = short.get_mut(key) {
                shrink(value, &mut share.clone());
                size += value.to_string().len();
            }
        }
        if text {
            for block in short.get_mut("content").and_then(Value::as_array_mut).into_iter().flatten().filter(|block| text_block(block)) {
                shrink(&mut block["content"]["text"], &mut share.clone());
                size += block.to_string().len();
            }
        }
        if size <= OUTPUT || share == 0 {
            short["fullOutput"] = json!({"size": data.len()});
            return Some((short, data));
        }
        budget /= 2;
    }
}

// Keeps the JSON shape: readers find cell ids, errors and text where they were.
fn shrink(value: &mut Value, budget: &mut usize) {
    // Ids, names and flags, which readers match on.
    fn short(value: &Value) -> bool {
        !matches!(value, Value::Array(_) | Value::Object(_)) && value.as_str().is_none_or(|text| text.len() <= 80)
    }
    match value {
        Value::String(text) => {
            // A script result often arrives as JSON in a string.
            if text.starts_with(['{', '[']) {
                if let Ok(mut inner) = serde_json::from_str::<Value>(text) {
                    shrink(&mut inner, budget);
                    *text = inner.to_string();
                    return;
                }
            }
            text.truncate(text.floor_char_boundary((*budget).min(text.len())));
            *budget -= text.len();
        }
        Value::Array(items) => items.retain_mut(|item| {
            if *budget == 0 {
                return false;
            }
            *budget = budget.saturating_sub(8);
            shrink(item, budget);
            true
        }),
        Value::Object(fields) => {
            fields.retain(|key, item| {
                let keep = *budget > 0 || matches!(key.as_str(), "type" | "cell_id" | "running" | "error");
                *budget = budget.saturating_sub(key.len() + if short(item) { item.as_str().map_or(0, str::len) } else { 0 });
                keep
            });
            for item in fields.values_mut().filter(|item| !short(item)) {
                shrink(item, budget);
            }
        }
        _ => {}
    }
}

/// How long a quiet chat keeps its full tool output.
const KEPT: i64 = 7 * 24 * 3600 * 1_000_000_000;
const ROWS: usize = 16;
// Positive match: nothing running, asked or waited for, and untouched for the whole period.
const QUIET: &str = "last_event_at>0 AND last_event_at<?1 AND conversation_state IN ('idle','') AND waiting=''";

/// Deletes the full tool output of quiet chats, and shortens what is still in this machine's own
/// rows. Only `*.out` files and the output fields of finished calls go; safe to stop and repeat.
pub(in crate::gateway) fn expire(db: &mut Handle, home: &Path, now: i64) -> Result<()> {
    let cutoff = now - KEPT;
    let mut chats = Vec::new();
    let sql = format!("SELECT id,last_seq,node_id=(SELECT node_id FROM local_node WHERE id=1) AND archived_at=0 FROM sessions WHERE {QUIET}");
    scan_bound_rows(db, DB_PREPARE, sql.as_bytes(), &[&integer(cutoff)], 3, 4 << 10, |row| {
        chats.push((db_string(row)?, take_integer(row)?, take_integer(row)? == 1));
        Ok(true)
    })?;
    let sessions = home.join("network/sessions");
    let mut failed = Ok(());
    for (id, seq, owned) in chats {
        if !crate::gateway::worker::valid_id(&id) {
            continue;
        }
        let dir = sessions.join(&id);
        // One broken chat must not keep the others waiting, every hour.
        let chat = remove_outputs(&dir, cutoff).and_then(|()| if owned { shorten_rows(db, &dir, &id, seq, cutoff) } else { Ok(()) });
        failed = failed.and(chat);
    }
    failed
}

fn remove_outputs(dir: &Path, cutoff: i64) -> Result<()> {
    let root = dir.join("blobs");
    if !root.symlink_metadata().is_ok_and(|info| info.is_dir()) {
        return Ok(());
    }
    let cutoff = std::time::UNIX_EPOCH + Duration::from_nanos(cutoff.max(0) as u64);
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let output = name.to_str().and_then(|name| name.strip_suffix(".out")).is_some_and(|id| sha(id).is_some());
        // `metadata` of a directory entry does not follow links.
        let info = entry.metadata()?;
        if output && info.is_file() && info.modified()? < cutoff {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn shorten_rows(db: &mut Handle, dir: &Path, id: &str, seq: i64, cutoff: i64) -> Result<()> {
    // The sequence already done, so a finished chat is not read again every hour.
    let done = dir.join("trimmed");
    if fs::read_to_string(&done).is_ok_and(|text| text == seq.to_string()) {
        return Ok(());
    }
    let key = text_param(id);
    let still = format!("SELECT count(*) FROM sessions WHERE {QUIET} AND id=?2 AND last_seq=?3 AND node_id=(SELECT node_id FROM local_node WHERE id=1)");
    let mut after = 0;
    let mut size = ROWS;
    loop {
        let mut rows = 0;
        let mut short = Vec::new();
        scan_bound_rows(db, DB_PREPARE, b"SELECT seq,body FROM conversation_events WHERE session_id=? AND seq>?
            AND kind IN ('tool_call','tool_call_update') AND length(CAST(body AS BLOB)) BETWEEN 2049 AND 8388608
            ORDER BY seq LIMIT 16", &[&key, &integer(after)], 2, (8 << 20) + 64, |row| {
            after = take_integer(row)?;
            let body = db_string(row)?;
            rows += 1;
            let Ok(mut event) = serde_json::from_str::<Value>(&body) else { return Ok(true) };
            if let Some((payload, _)) = shorten(field(&event, "kind"), &event["payload"]) {
                event["payload"] = payload;
                short.push((after, body, event.to_string()));
            }
            Ok(true)
        })?;
        let mut left = &short[..];
        while !left.is_empty() {
            let (part, later) = left.split_at(size.min(left.len()));
            left = later;
            let started = std::time::Instant::now();
            execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
            let written = (|| -> Result<bool> {
                // A message may have arrived since the chat was listed.
                let quiet = integer_query(db, still.as_bytes(), &[&integer(cutoff), &key, &integer(seq)])? == Some(1);
                for (seq, old, new) in part.iter().filter(|_| quiet) {
                    execute(db, DB_EXEC, &[b"UPDATE conversation_events SET body=? WHERE session_id=? AND seq=? AND body=?",
                        &text_param(new), &key, &integer(*seq), &text_param(old)])?;
                }
                execute(db, DB_EXEC, &[b"COMMIT"])?;
                Ok(quiet)
            })();
            match written {
                Ok(true) => (),
                Ok(false) => return Ok(()),
                Err(error) => {
                    execute(db, DB_EXEC, &[b"ROLLBACK"])?;
                    return Err(error);
                }
            }
            crate::state::give_way(db, started.elapsed(), &mut size, 1..=ROWS)?;
        }
        if rows < ROWS {
            break;
        }
    }
    private_dir(dir)?;
    fs::write(done, seq.to_string())?;
    Ok(())
}

fn stored(dir: &Path, data: &[u8]) -> Result<String, (u16, &'static str)> {
    store(dir, data).map_err(|_| (400, INVALID))
}

// Crew thread attachments are not advertised: only the thread's owner serves them.
pub(in crate::gateway) fn keep(dir: &Path, data: &[u8]) -> Result<Value, (u16, &'static str)> {
    let id = stored(dir, data)?;
    Ok(json!({"sha":id,"mime":mime(data)}))
}

pub(in crate::gateway) fn save(
    db: &mut Handle,
    dir: &Path,
    data: &[u8],
) -> Result<Value, (u16, &'static str)> {
    let id = stored(dir, data)?;
    let session = dir
        .file_name()
        .and_then(OsStr::to_str)
        .filter(|s| valid_id(s))
        .ok_or((400, INVALID))?;
    advertise(db, session, &id, data.len())?;
    Ok(json!({"sha":id,"mime":mime(data)}))
}
pub(in crate::gateway) fn advertise(
    db: &mut Handle,
    session: &str,
    id: &str,
    size: usize,
) -> Result<(), (u16, &'static str)> {
    execute(db,DB_EXEC,&[b"INSERT INTO blob_locations(sha,node_id,session_id,size) VALUES (?,(SELECT node_id FROM local_node WHERE id=1),?,?) ON CONFLICT(sha,node_id) DO UPDATE SET session_id=excluded.session_id,size=excluded.size WHERE session_id<>excluded.session_id OR size<>excluded.size",&text_param(id),&text_param(session),&integer(size as i64)]).map_err(|_|(500,"could not record blob location"))?;
    Ok(())
}

pub(in crate::gateway) fn receive(req: &mut Request) -> Result<Vec<u8>, (u16, &'static str)> {
    // An empty upload has no body socket to bound; the store rejects it like Go does.
    if req.body_length() == Some(0) {
        return Ok(Vec::new());
    }
    let _guard = UPLOAD.lock().unwrap();
    // An in-process request (an MCP tool's upload) has no socket: its body is already in memory.
    let socket = match req.upgrade_socket() {
        Ok(socket) => Some(socket),
        Err(e) if e.kind() == std::io::ErrorKind::NotConnected => None,
        Err(_) => return Err((500, "could not set blob upload deadline")),
    };
    let (sent, done) = std::sync::mpsc::channel();
    let deadline = thread::spawn(move || {
        if matches!(
            done.recv_timeout(Duration::from_secs(30)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            if let Some(socket) = socket {
                let _ = socket.shutdown(std::net::Shutdown::Read);
            }
        }
    });
    let mut body = Vec::new();
    let expected = req.body_length();
    let n = req
        .as_reader()
        .take(LIMIT as u64 + 2)
        .read_to_end(&mut body);
    let timed_out = sent.send(()).is_err();
    let _ = deadline.join();
    if timed_out
        || n.is_err()
        || expected.is_some_and(|len| len != body.len())
        || body.len() > LIMIT + 1
    {
        return Err((400, "invalid blob"));
    }
    Ok(body)
}

#[test]
fn large_tool_output_keeps_a_small_preview_and_the_whole_in_its_own_file() -> Result<()> {
    let long = "line é\n".repeat(2000);
    let image = json!({"type":"content","content":{"type":"image","data":"i".repeat(4000),"mimeType":"image/png"}});
    let diff = json!({"type":"diff","path":"a.rs","oldText":"x".repeat(4000),"newText":"y"});
    let text = json!({"type":"content","content":{"type":"text","text":long}});
    let payload = json!({"toolCallId":"call","status":"completed",
        "rawOutput":{"cell_id":"c1","output":long,"rows":vec!["row"; 5000]},
        "content":[text, diff, image]});
    let (short, full) = shorten("tool_call_update", &payload).unwrap();
    let kept = short["rawOutput"].to_string().len() + short["content"][0].to_string().len();
    assert!(kept <= OUTPUT, "{kept}");
    assert_eq!((&short["toolCallId"], &short["status"]), (&payload["toolCallId"], &payload["status"]));
    assert_eq!((&short["content"][1], &short["content"][2]), (&payload["content"][1], &payload["content"][2]));
    assert_eq!(short["rawOutput"]["cell_id"], "c1");
    assert!(short["content"][0]["content"]["text"].as_str().unwrap().starts_with("line é\n"));
    assert_eq!(short["fullOutput"]["size"], full.len());
    let full_value: Value = serde_json::from_slice(&full)?;
    assert_eq!(full_value["rawOutput"], payload["rawOutput"]);
    assert_eq!(full_value["content"], json!([text]));
    assert!(shorten("tool_call_update", &short).is_none(), "shortening twice changes nothing");
    // Content that can be the agent's input is not output: a plan, a brief.
    for input in [json!({"status":"pending","content":[text]}), json!({"status":"completed","rawInput":{},"content":[text]})] {
        assert!(shorten("tool_call_update", &input).is_none(), "{input}");
    }
    assert!(shorten("tool_call", &json!({"status":"completed","content":[text]})).is_none());
    for kind in ["prompt", "agent_message_chunk", "agent_thought_chunk", "plan", "permission_request"] {
        assert!(shorten(kind, &payload).is_none(), "{kind}");
    }
    let dir = tempfile::tempdir()?;
    let id = store_output(dir.path(), &full)?;
    assert_eq!(load_output(dir.path(), &id)?, full);
    assert!(load(dir.path(), &id).is_err(), "an output is not an attachment");
    Ok(())
}

#[test]
fn quiet_chats_lose_only_tool_output_and_a_stopped_pass_repeats_safely() -> Result<()> {
    let Some(library) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return Ok(());
    };
    let home = tempfile::tempdir()?;
    let lib = libraries::open_test_lib(Path::new(&library), "libap_db")?;
    let mut db = state::bootstrap::open(home.path(), &lib)?;
    let now = 30 * 24 * 3600 * 1_000_000_000_i64;
    let long = "x".repeat(5000);
    let text = json!([{"type":"content","content":{"type":"text","text":long}}]);
    let picture = json!({"type":"content","content":{"type":"image","data":long,"mimeType":"image/png"}});
    // What tells a sleeping chat from one with a scheduled job: the tool's names, and a turn's origin.
    let named = json!({"toolCallId":"c","status":"completed","title":"CronCreate","name":"CronCreate","kind":"other","_meta":{"claudeCode":{"toolName":"CronCreate"}}});
    let mut output = named.clone();
    output["rawOutput"] = json!(long);
    output["content"] = json!([picture]);
    // Seq 1 is the only tool output; everything else must keep its bytes.
    let events = [
        ("tool_call_update", output),
        ("usage_update", json!({"used":1,"_meta":{"_claude/origin":{"kind":"task-notification"},"note":long}})),
        ("prompt", json!({"text":{"text":long},"images":[{"blob":"sha256:aa"}]})),
        ("agent_message_chunk", json!({"text":{"text":long}})),
        ("agent_thought_chunk", json!({"text":{"text":long}})),
        ("plan", json!({"entries":[{"content":long}]})),
        ("permission_request", json!({"toolCall":{"content":text}})),
        ("tool_call", json!({"toolCallId":"p","kind":"switch_mode","status":"pending","rawInput":{"plan":long},"content":text})),
    ];
    let chats = [
        ("session-quiet", "idle", "", 1, true), ("session-working", "working", "", 1, true), ("session-asking", "needs_you", "", 1, true),
        ("session-waiting", "idle", r#"[{"kind":"task"}]"#, 1, true), ("session-recent", "idle", "", now - 1, true), ("session-theirs", "idle", "", 1, false),
    ];
    let mut outputs = BTreeMap::new();
    let mut attachments = BTreeMap::new();
    for (id, state, waiting, at, mine) in chats {
        execute(&mut db, DB_EXEC, &[b"INSERT INTO sessions(id,directory,harness,transport,conversation_state,waiting,last_event_at,last_seq,node_id)
            SELECT ?1,'/test','claude','acp',?2,?3,?4,?5,CASE WHEN ?6 THEN node_id ELSE 'peer' END FROM local_node",
            &text_param(id), &text_param(state), &text_param(waiting), &integer(at), &integer(events.len() as i64), &integer(mine.into())])?;
        for (i, (kind, payload)) in events.iter().enumerate() {
            let seq = i as i64 + 1;
            let body = json!({"seq":seq,"ts":1,"kind":kind,"payload":payload}).to_string();
            execute(&mut db, DB_EXEC, &[b"INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", &text_param(id), &integer(seq), &text_param(&body)])?;
        }
        let dir = home.path().join("network/sessions").join(id);
        std::fs::create_dir_all(&dir)?;
        let sha = store_output(&dir, b"full output")?;
        outputs.insert(id, dir.join("blobs").join(format!("{sha}.out")));
        let image = store(&dir, b"\x89PNG\r\n\x1a\nstill referenced")?;
        attachments.insert(id, dir.join("blobs").join(image));
    }
    let bodies = |db: &mut Handle, id: &str| -> Result<Vec<String>> {
        let mut rows = Vec::new();
        scan_bound_rows(db, DB_PREPARE, b"SELECT body FROM conversation_events WHERE session_id=? ORDER BY seq", &[&text_param(id)], 1, 1 << 20, |row| {
            rows.push(db_string(row)?);
            Ok(true)
        })?;
        Ok(rows)
    };
    let before = bodies(&mut db, "session-quiet")?;
    // The files are newer than the cutoff at first, as in a chat that just wrote them.
    expire(&mut db, home.path(), now)?;
    assert!(outputs["session-quiet"].exists(), "a file written since the cutoff stays");
    let old = std::time::UNIX_EPOCH + Duration::from_secs(1);
    for path in outputs.values().chain(attachments.values()) {
        File::options().write(true).open(path)?.set_modified(old)?;
    }
    expire(&mut db, home.path(), now)?;
    let after = bodies(&mut db, "session-quiet")?;
    assert_eq!(&after[1..], &before[1..]);
    let short: Value = serde_json::from_str(&after[0])?;
    assert!(after[0].len() < 8000 && short["payload"]["fullOutput"]["size"].as_u64() > Some(5000), "{}", after[0].len());
    assert_eq!(short["payload"]["content"][0], picture);
    for (key, value) in named.as_object().unwrap() {
        assert_eq!(&short["payload"][key], value, "{key}");
    }
    for (id, ..) in chats {
        let kept = !matches!(id, "session-quiet" | "session-theirs");
        assert_eq!(outputs[id].exists(), kept, "{id}");
        assert!(attachments[id].exists(), "{id}");
        if id != "session-quiet" {
            assert_eq!(bodies(&mut db, id)?, before, "{id}");
        }
    }
    // The shortened row is logged, so other copies shorten too.
    assert_eq!(integer_query(&mut db, b"SELECT count(*) FROM sync_log WHERE \"table\"='conversation_events' AND op='update'", &[])?, Some(1));
    // Stopped before the mark was written: the next pass changes nothing.
    std::fs::remove_file(home.path().join("network/sessions/session-quiet/trimmed"))?;
    expire(&mut db, home.path(), now)?;
    assert_eq!(bodies(&mut db, "session-quiet")?, after);
    Ok(())
}

#[test]
fn no_quota_and_integrity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    let data = b"\x89PNG\r\n\x1a\n";
    let hash = store(dir, data)?;
    assert_eq!(mime(&load(dir, &hash)?), "image/png");
    assert!(sha("../malformed").is_none());
    File::create(dir.join("blobs/huge"))?.set_len(100 << 20)?;
    for i in 1..200 {
        File::create(dir.join(format!("blobs/{i}")))?;
    }
    assert_eq!(store(dir, data)?, hash);
    store(dir, b"x")?;
    fs::write(dir.join("blobs").join(&hash), b"broken")?;
    assert!(load(dir, &hash).is_err());
    assert!(store(dir, data).is_err());
    Ok(())
}

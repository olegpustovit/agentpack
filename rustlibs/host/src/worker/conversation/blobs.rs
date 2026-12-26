use super::*;
use sha2::{Digest, Sha256};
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
    let mut options = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        options.mode(0o700);
    }
    options.recursive(true).create(&root)?;
    if !root.symlink_metadata()?.is_dir() {
        return Err(INVALID.into());
    }
    Ok(root)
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

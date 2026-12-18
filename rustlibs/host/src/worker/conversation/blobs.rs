use super::*;
use sha2::{Digest, Sha256};
use std::fs::File;
use tiny_http::Header;

pub(in crate::gateway) const LIMIT: usize = 20 << 20;
const QUOTA: &str = "session attachment storage limit reached";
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
    let id = sha(reference.strip_prefix("sha256:").unwrap_or(reference)).ok_or(INVALID)?;
    let root = dir.join("blobs");
    if !dir.symlink_metadata()?.is_dir() || !root.symlink_metadata()?.is_dir() {
        return Err(INVALID.into());
    }
    let path = root.join(&id);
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
    let mut total = data.len() as u64;
    for (count, file) in fs::read_dir(&root)?.enumerate() {
        let meta = file?.metadata()?;
        if !meta.is_file() {
            return Err(INVALID.into());
        }
        total = total.saturating_add(meta.len());
        if count >= 127 || total > 100 << 20 {
            return Err(QUOTA.into());
        }
    }
    let mut tmp = tempfile::NamedTempFile::new_in(&root)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    #[cfg(unix)]
    File::open(root)?.sync_all()?;
    Ok(id)
}

fn stored(dir: &Path, data: &[u8]) -> Result<String, (u16, &'static str)> {
    store(dir, data).map_err(|e| {
        if e.to_string() == QUOTA {
            (507, QUOTA)
        } else {
            (400, INVALID)
        }
    })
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
fn quotas_and_integrity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    let data = b"\x89PNG\r\n\x1a\n";
    let hash = store(dir, data)?;
    assert_eq!(mime(&load(dir, &hash)?), "image/png");
    assert!(sha("../malformed").is_none());
    let huge = dir.join("blobs/huge");
    File::create(&huge)?.set_len(100 << 20)?;
    assert_eq!(store(dir, b"x").unwrap_err().to_string(), QUOTA);
    fs::remove_file(huge)?;
    for i in 1..128 {
        File::create(dir.join(format!("blobs/{i}")))?;
    }
    assert_eq!(store(dir, data)?, hash);
    assert_eq!(store(dir, b"x").unwrap_err().to_string(), QUOTA);
    fs::write(dir.join("blobs").join(&hash), b"broken")?;
    assert!(load(dir, &hash).is_err());
    assert!(store(dir, data).is_err());
    Ok(())
}

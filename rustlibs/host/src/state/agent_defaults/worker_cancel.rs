use super::*;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use std::fs::{File, Metadata};
use std::net::Ipv4Addr;
use std::path::Path;

const MISSING: Failure = (404, "session unavailable");
const WORKER_FAILED: Failure = (502, "session unavailable");
const READ_ONLY: Failure = (403, "read-only actor cannot modify this session");
const MAX_CANCEL_BODY: u64 = 4 << 10;
const MAX_WORKER_REPLY: u64 = 4 << 20;

pub(super) struct Route {
    id: String,
    queue: Option<String>,
}

impl Route {
    pub(super) fn parse(path: &str) -> Option<Self> {
        let (id, action) = path
            .strip_prefix("/api/sessions/")?
            .split_once("/conversation/")?;
        let id = percent_decode_str(id).decode_utf8().ok()?.into_owned();
        let queue = if action == "cancel" {
            None
        } else {
            let id = percent_decode_str(action.strip_prefix("queue/")?)
                .decode_utf8()
                .ok()?;
            if id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return None;
            }
            Some(id.into_owned())
        };
        Some(Self { id, queue })
    }

    pub(super) fn respond(
        self,
        db: &mut Handle,
        request: &mut Request,
        lifecycle: Option<&lifecycle::Lifecycle>,
        same_origin: bool,
        home: &Path,
    ) -> Result<Reply, Failure> {
        let method = if self.queue.is_some() {
            Method::Delete
        } else {
            Method::Post
        };
        if request.method() != &method {
            return Ok(add(
                error(405, "Method Not Allowed"),
                "Allow",
                method.as_str(),
            ));
        }
        let hash = browser_auth::request_session(db, request, lifecycle, same_origin, true)?;
        let query = request.url().split_once('?').map_or("", |(_, query)| query);
        let node = url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "node")
            .map(|(_, v)| v.into_owned());
        let operation = unique_header(request, "Idempotency-Key")
            .ok()
            .flatten()
            .map(str::to_owned);
        let mut body = Vec::new();
        let oversized = if self.queue.is_none() {
            request
                .as_reader()
                .take(MAX_CANCEL_BODY + 1)
                .read_to_end(&mut body)
                .map_err(|_| (400, "invalid request"))?;
            body.len() as u64 > MAX_CANCEL_BODY
        } else {
            false
        };
        // Recheck account authority after reading the body. Release the database
        // snapshot before opening the private endpoint or waiting for the worker.
        transaction(db, false, |db| {
            authorize(db, &self.id, node.as_deref(), hash.as_ref())
        })?;
        if oversized {
            return Err((400, "invalid request"));
        }
        let endpoint = WorkerRecord::load(home, &self.id)?;
        endpoint.cancel(self.queue.as_deref(), operation.as_deref(), &body)
    }
}

fn authorize(
    db: &mut Handle,
    id: &str,
    node: Option<&str>,
    hash: Option<&[u8; 33]>,
) -> Result<(), Failure> {
    let (email, incarnation) = if let Some(hash) = hash {
        let actor = browser_auth::authenticate(db, hash, now_ms()?)
            .map_err(|_| LOGIN)?
            .ok_or(LOGIN)?;
        (actor.email, actor.incarnation)
    } else {
        let actor = lifecycle::local_account(db)?.ok_or(READ_ONLY)?;
        (actor.email, actor.incarnation)
    };
    if !id.starts_with("session-")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(MISSING);
    }
    let session = saved_sessions::lookup(db, id, false, "")?.ok_or(MISSING)?;
    if !session.readable_by(&email, &incarnation) {
        return Err((404, "session not found"));
    }
    if session.archived_at.is_some() {
        return Err((409, "archived"));
    }
    if node.is_some_and(|node| !node.is_empty() && node != session.node_id) {
        return Err((400, "session belongs to another node"));
    }
    let local = integer_query(
        db,
        b"SELECT node_id=? FROM local_node WHERE id=1",
        &[&text_param(&session.node_id)],
    )
    .map_err(|_| UNAVAILABLE)?
        == Some(1);
    if !local
        || session.node_id.is_empty()
        || session.transport != "acp"
        || session.ended_at.is_some()
    {
        return Err(MISSING);
    }
    if !session.writable_by_account(&email, &incarnation, hash.is_none()) {
        return Err(READ_ONLY);
    }
    Ok(())
}

#[derive(Deserialize)]
struct WorkerRecord {
    id: String,
    address: SocketAddr,
    secret: String,
}

impl WorkerRecord {
    fn load(home: &Path, id: &str) -> Result<Self, Failure> {
        let mut directory = home.to_path_buf();
        for component in [None, Some("network"), Some("sessions"), Some(id)] {
            if let Some(component) = component {
                directory.push(component);
            }
            let metadata = directory.symlink_metadata().map_err(|_| MISSING)?;
            if !metadata.is_dir() || !private_path(&metadata) {
                return Err(MISSING);
            }
        }
        let path = directory.join("worker.json");
        let metadata = path.symlink_metadata().map_err(|_| MISSING)?;
        if !metadata.is_file() || !private_path(&metadata) {
            return Err(MISSING);
        }
        let mut data = Vec::new();
        File::open(path)
            .map_err(|_| MISSING)?
            .take(4097)
            .read_to_end(&mut data)
            .map_err(|_| MISSING)?;
        if data.len() > 4096 {
            return Err(MISSING);
        }
        let record: Self = serde_json::from_slice(&data).map_err(|_| MISSING)?;
        if record.id != id
            || record.address.ip() != Ipv4Addr::LOCALHOST
            || record.address.port() == 0
            || record.secret.len() != 64
            || !record.secret.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(MISSING);
        }
        Ok(record)
    }

    fn cancel(
        &self,
        queue: Option<&str>,
        operation: Option<&str>,
        body: &[u8],
    ) -> Result<Reply, Failure> {
        let client = lifecycle::local_client(std::time::Duration::from_secs(30));
        let bearer = format!("Bearer {}", self.secret);
        let mut response = if let Some(queue) = queue {
            client
                .delete(format!(
                    "http://{}/conversation/queue/{queue}",
                    self.address
                ))
                .header("Authorization", &bearer)
                .call()
        } else {
            let mut request = client
                .post(format!("http://{}/conversation/cancel", self.address))
                .header("Authorization", &bearer)
                .header("Content-Type", "application/json");
            if let Some(operation) = operation {
                request = request.header("Idempotency-Key", operation);
            }
            request.send(body)
        }
        .map_err(|_| WORKER_FAILED)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(WORKER_FAILED);
        }
        let content_type = response
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let data = response
            .body_mut()
            .with_config()
            .limit(MAX_WORKER_REPLY)
            .read_to_vec()
            .map_err(|_| WORKER_FAILED)?;
        let mut reply = Response::from_data(data).with_status_code(status.as_u16());
        if let Some(content_type) = content_type {
            if let Ok(header) = Header::from_bytes("Content-Type", content_type) {
                reply.add_header(header);
            }
        }
        Ok(reply)
    }
}

#[cfg(unix)]
fn private_path(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o077 == 0
}

#[cfg(windows)]
fn private_path(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    // The managed home already has an owner-only DACL. Do not follow junctions out of it.
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

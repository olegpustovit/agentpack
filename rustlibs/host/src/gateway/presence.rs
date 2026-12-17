use super::{
    bound_rows, execute, integer, json_response, lifecycle, text_param, worker_conversation, Call,
    Failure, Gateway, Reply, Request, DB_EXEC,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::Read,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tiny_http::Method;

pub(crate) const RUNNING: &str = "{\"interactive\":false,\"running\":true,\"restarting\":false,\"rows\":0,\"columns\":0,\"exit_code\":-1}\n";
const ENDED: &str = "{\"interactive\":false,\"running\":false,\"restarting\":false,\"rows\":0,\"columns\":0,\"exit_code\":-1}";

#[cfg(unix)]
pub(crate) struct GatewayClient {
    origin: String,
    authorization: String,
}

#[cfg(unix)]
impl GatewayClient {
    pub(crate) fn existing(home: &Path) -> Option<Self> {
        let (node, address) = lifecycle::load_node(&home.join("network")).ok()?;
        Some(Self {
            origin: format!("http://{address}"),
            authorization: format!("Bearer {}", node.secret),
        })
    }

    pub(crate) fn request(&self, method: &str, path: &str, body: &str) -> Result<(), String> {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.origin))
            .header("Authorization", &self.authorization)
            .body(body)
            .map_err(|error| error.to_string())?;
        let reply = lifecycle::local_client(std::time::Duration::from_secs(2))
            .run(request)
            .map_err(|error| error.to_string())?;
        if reply.status() == 200 {
            Ok(())
        } else {
            Err(format!("gateway presence returned {}", reply.status()))
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Info {
    directory: String,
    definition_root: String,
    harness: String,
    mode: String,
    name: String,
    title: String,
    transport: String,
    project_key: String,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(rename = "id")]
    _id: Option<String>,
    #[serde(rename = "state")]
    _state: Value,
    #[serde(rename = "reachable")]
    _reachable: bool,
}

#[derive(Deserialize)]
struct Worker {
    id: String,
    address: std::net::SocketAddrV4,
    secret: String,
    #[serde(default)]
    session: Value,
}

pub(super) fn set(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_nanos()).ok())
        .ok_or(super::UNAVAILABLE)?;
    if *request.method() == Method::Delete {
        execute(g.db, DB_EXEC, &[
            b"UPDATE sessions SET ended_at=CASE WHEN ended_at=0 THEN ? ELSE ended_at END,
              state=CASE WHEN ended_at=0 THEN ? ELSE state END,
              conversation_state=CASE WHEN ended_at=0 AND transport='acp' THEN 'idle' ELSE conversation_state END,
              subagents=CASE WHEN ended_at=0 THEN '' ELSE subagents END,
              waiting=CASE WHEN ended_at=0 THEN '' ELSE waiting END,
              hidden=CASE WHEN transport='acp' AND NOT EXISTS (SELECT 1 FROM conversation_events
                WHERE session_id=sessions.id AND (kind IN ('prompt','user_message_chunk') OR
                kind='notice' AND json_extract(body,'$.payload.severity')='error')) THEN 1 ELSE hidden END
              WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1)",
            &integer(now), &text_param(ENDED), &text_param(&id),
        ]).map_err(|_| (500, "could not persist session end"))?;
        return Ok(json_response("{\"ended\":true}\n".into()));
    }
    let missing = (404, "session unavailable");
    let data = worker_conversation::read_private_session_file(g.archive.home, &id, "worker.json")
        .map_err(|_| missing)?;
    let worker: Worker = serde_json::from_slice(&data).map_err(|_| missing)?;
    if worker.id != id
        || !worker.address.ip().is_loopback()
        || worker.address.port() == 0
        || worker.secret.len() != 64
    {
        return Err(missing);
    }
    let mut body = Vec::new();
    request
        .as_reader()
        .take(super::BODY_LIMIT + 1)
        .read_to_end(&mut body)
        .map_err(|_| (400, "invalid request"))?;
    if body.len() as u64 > super::BODY_LIMIT {
        return Err((400, "invalid request"));
    }
    let mut decoder = serde_json::Deserializer::from_slice(&body);
    let info = Info::deserialize(&mut decoder).map_err(|_| (400, "invalid request"))?;
    decoder
        .end()
        .map_err(|_| (400, "expected one JSON object"))?;
    let folder = folder_id(Path::new(&info.directory)).map_err(|_| super::UNAVAILABLE)?;
    let node = hostname::get().map_err(|_| super::UNAVAILABLE)?;
    let mut actor = json!({"kind":"local","node":node.to_string_lossy()});
    let email = match lifecycle::local_account(g.db)? {
        Some(account) => {
            actor["account"] = json!(true);
            actor["incarnation"] = json!(account.incarnation);
            actor["user"] = json!(account.email);
            account.email
        }
        None => {
            let user = if cfg!(windows) { "USERNAME" } else { "USER" };
            if let Ok(user) = std::env::var(user) {
                actor["user"] = json!(user);
            }
            String::new()
        }
    };
    let origin = worker.session["project_origin"]
        .as_str()
        .unwrap_or_default();
    let started = info
        .started_at
        .and_then(|time| time.timestamp_nanos_opt())
        .unwrap_or(now);
    let mut written = false;
    bound_rows(g.db, super::DB_PREPARE, b"INSERT INTO sessions
        (id,last_used,folder_id,name,directory,definition_root,harness,mode,transport,agent_capabilities,state,started_at,started_by,title,project_origin,project_key,owner_email,node_id)
        VALUES(?,?,?,?,?,?,?,?,?,'null',?,?,?,?,?,?,?,(SELECT node_id FROM local_node WHERE id=1))
        ON CONFLICT(id) DO UPDATE SET last_used=excluded.last_used,folder_id=excluded.folder_id,
        directory=excluded.directory,definition_root=excluded.definition_root,harness=excluded.harness,
        mode=excluded.mode,transport=excluded.transport,agent_session_id='',agent_capabilities='null',
        conversation_state=CASE WHEN excluded.transport='acp' THEN sessions.conversation_state ELSE '' END,
        state=excluded.state,started_at=excluded.started_at,started_by=excluded.started_by,
        project_origin=excluded.project_origin,project_key=excluded.project_key,owner_email=excluded.owner_email,
        node_id=excluded.node_id,closed_at=CASE WHEN sessions.ended_at>0 THEN 0 ELSE sessions.closed_at END,
        ended_at=0 WHERE sessions.archived_at=0 RETURNING id",
        &[
            &text_param(&id), &integer(now), &text_param(&folder), &text_param(&info.name),
            &text_param(&info.directory), &text_param(&info.definition_root), &text_param(&info.harness),
            &text_param(&info.mode), &text_param(&info.transport), &text_param(RUNNING.trim_end()),
            &integer(started), &text_param(&actor.to_string()), &text_param(&info.title),
            &text_param(origin), &text_param(&info.project_key), &text_param(&email),
        ], 1, |row| { written = super::db_string(row)? == id; Ok(()) },
    ).map_err(|_| (500, "could not register session"))?;
    if !written {
        return Err((500, "could not register session"));
    }
    Ok(json_response("{\"registered\":true}\n".into()))
}

#[cfg(unix)]
pub(super) fn folder_id(path: &Path) -> std::io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let info = path.metadata()?;
    if !info.is_dir() {
        return Err(std::io::Error::other("not a directory"));
    }
    Ok(format!("{:x}", info.ino()))
}

#[cfg(windows)]
pub(super) fn folder_id(path: &Path) -> std::io::Result<String> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_READ_ATTRIBUTES,
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if !file.metadata()?.is_dir() {
        return Err(std::io::Error::other("not a directory"));
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(format!(
        "{:x}:{:x}:{:x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

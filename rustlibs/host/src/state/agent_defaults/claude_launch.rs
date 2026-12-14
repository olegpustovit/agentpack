use super::*;
use crate::claude_acp::gateway::Adapter;
use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const MISSING: Failure = (404, "session not found");
const BUSY: Failure = (409, "session already has a worker");
const PREPARE: Failure = (409, "prepare this Claude session with Agentpack first");
const START_FAILED: Failure = (502, "could not start Claude ACP");

#[derive(Default)]
pub(super) struct Launches(HashMap<String, Running>);

struct Running {
    admission: Admission,
    adapter: Adapter,
    _lease: File,
}

#[derive(PartialEq, Eq)]
struct Admission {
    incarnation: String,
    directory: String,
    project: String,
    mode: String,
    native_id: String,
    code_mode: bool,
    replace: bool,
}

pub(super) fn session_id(path: &str) -> Option<String> {
    let encoded = path
        .strip_prefix("/api/sessions/")?
        .strip_suffix("/conversation/launch")?;
    let id = percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .ok()?;
    (id.starts_with("session-")
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then(|| id.into_owned())
}

impl Launches {
    pub(super) fn respond(
        &mut self,
        db: &mut Handle,
        request: &mut Request,
        same_origin: bool,
        home: &Path,
        id: &str,
    ) -> Result<Reply, Failure> {
        if request.method() != &Method::Post {
            return Ok(add(error(405, "Method Not Allowed"), "Allow", "POST"));
        }
        let hash =
            browser_auth::request_session(db, request, None, same_origin, true)?.ok_or(LOGIN)?;
        let query = request.url().split_once('?').map_or("", |(_, query)| query);
        let node = url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "node")
            .map(|(_, node)| node.into_owned());
        let authorize = |db: &mut Handle| {
            transaction(db, false, |db| authorize(db, &hash, id, node.as_deref()))
        };
        let admitted = authorize(db)?;
        if request
            .as_reader()
            .take(1)
            .read_to_end(&mut Vec::new())
            .map_err(|_| (400, "invalid request"))?
            != 0
        {
            return Err((400, "launch expects an empty body"));
        }
        if authorize(db)? != admitted {
            return Err(PREPARE);
        }
        self.0.retain(|_, entry| entry.adapter.running());
        if let Some(entry) = self.0.get(id) {
            if entry.admission != admitted {
                return Err(BUSY);
            }
            return Ok(launch_reply(&entry.adapter.native_id));
        }
        // A Go worker record reserves this session from the prepared launcher.
        let worker = home.join("network/sessions").join(id).join("worker.json");
        match worker.symlink_metadata() {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(BUSY),
        }
        let (plugins, lease) = staged_plugins(home, &admitted).map_err(|_| PREPARE)?;
        let cwd = absolute_directory(&admitted.directory).map_err(|_| PREPARE)?;
        let claude = claude_executable().ok_or(PREPARE)?;
        let mut adapter = Adapter::start(
            &claude,
            &cwd,
            plugins,
            admitted.replace,
            admitted.code_mode,
            &admitted.native_id,
        )
        .map_err(|_| {
            eprintln!("ap-host: Claude ACP startup failed");
            START_FAILED
        })?;
        if authorize(db)? != admitted
            || !matches!(worker.symlink_metadata(), Err(err) if err.kind() == io::ErrorKind::NotFound)
        {
            return Err(BUSY);
        }
        if !adapter.running() {
            return Err(START_FAILED);
        }
        let reply = launch_reply(&adapter.native_id);
        self.0.insert(
            id.into(),
            Running {
                admission: admitted,
                adapter,
                _lease: lease,
            },
        );
        Ok(reply)
    }
}

fn launch_reply(native_id: &str) -> Reply {
    add(
        Response::from_string(serde_json::json!({"agent_session_id":native_id}).to_string()),
        "Content-Type",
        "application/json",
    )
}

fn authorize(
    db: &mut Handle,
    hash: &[u8],
    id: &str,
    node: Option<&str>,
) -> Result<Admission, Failure> {
    let actor = browser_auth::authenticate(db, hash, now_ms()?)
        .map_err(|_| LOGIN)?
        .ok_or(LOGIN)?;
    let row = saved_sessions::lookup(db, id, true, "")?
        .filter(|row| row.readable(&actor))
        .ok_or(MISSING)?;
    if row.archived_at.is_some() {
        return Err((409, "archived"));
    }
    if !actor.owner || !row.writable_by_account(&actor.email, &actor.incarnation, false) {
        return Err((403, "read-only actor cannot launch this session"));
    }
    let local = lifecycle::local_account(db)?
        .filter(|local| {
            local.owner && local.incarnation == actor.incarnation && local.email == actor.email
        })
        .ok_or(OWNER)?;
    if node.is_some_and(|node| !node.is_empty() && node != row.node_id) {
        return Err((400, "session belongs to another node"));
    }
    let is_local = integer_query(
        db,
        b"SELECT node_id=? FROM local_node WHERE id=1",
        &[&text_param(&row.node_id)],
    )
    .map_err(|_| UNAVAILABLE)?
        == Some(1);
    if !is_local || row.node_id.is_empty() || row.transport != "acp" || row.harness != "claude" {
        return Err(MISSING);
    }
    if row.closed_at.is_some() || row.ended_at.is_some() || row.git_identity.is_some() {
        return Err(PREPARE);
    }
    Ok(Admission {
        incarnation: local.incarnation,
        project: if row.definition_root.is_empty() {
            row.directory.clone()
        } else {
            row.definition_root
        },
        directory: row.directory,
        mode: if row.mode.is_empty() {
            "default".into()
        } else {
            row.mode
        },
        native_id: row.agent_session_id,
        code_mode: row.tools && row.replace_shell,
        replace: row.tools && !row.keep_native_subagents,
    })
}

fn staged_plugins(home: &Path, spec: &Admission) -> io::Result<(PathBuf, File)> {
    use std::os::unix::ffi::OsStrExt;
    let owner = home.metadata()?.uid();
    let project = absolute_directory(&spec.project)?;
    let digest = hex(&Sha256::digest(project.as_os_str().as_bytes())[..8]);
    let root = match std::env::var_os("AGENTPACK_STAGING_ROOT") {
        Some(staging) if Path::new(&staging).is_absolute() => {
            PathBuf::from(staging).join("projects").join(&digest)
        }
        Some(_) => return Err(invalid()),
        None => std::env::temp_dir().join(format!("agentpack-{digest}")),
    };
    if !private(&root.symlink_metadata()?, owner, true) {
        return Err(invalid());
    }
    let modes = root.join("modes");
    if !private(&modes.symlink_metadata()?, owner, true) {
        return Err(invalid());
    }
    let mode = if spec.mode == "default" {
        spec.mode.clone()
    } else {
        let name: String = spec
            .mode
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() {
                    ch.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let name = name.trim_matches('-');
        let name = if name.is_empty() { "mode" } else { name };
        format!("{name}-{}", hex(&Sha256::digest(spec.mode.as_bytes())[..4]))
    };
    let guard = regular_owned(&modes.join(format!("{mode}.current.lock")), owner)?;
    guard.try_lock_shared()?;
    let pointer = regular_owned(&modes.join(format!("{mode}.current")), owner)?;
    let mut name = String::new();
    pointer.take(1025).read_to_string(&mut name)?;
    if name.len() > 1024 {
        return Err(invalid());
    }
    let name = name.trim();
    let suffix = name
        .strip_prefix(&format!("{mode}-g-"))
        .filter(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(invalid)?;
    let stage = modes.join(format!("{mode}-g-{suffix}"));
    let lease = regular_owned(&stage.with_extension("lease"), owner)?;
    lease.try_lock_shared()?;
    if !private(&stage.symlink_metadata()?, owner, true) {
        return Err(invalid());
    }
    let plugins = stage.join("plugins");
    for directory in [&plugins, &plugins.join("agentpack-bundle")] {
        let info = directory.symlink_metadata()?;
        if !info.is_dir() || info.uid() != owner || info.mode() & 0o022 != 0 {
            return Err(invalid());
        }
    }
    regular_owned(
        &plugins.join("agentpack-bundle/agentpack-settings.json"),
        owner,
    )?;
    Ok((plugins, lease))
}

fn absolute_directory(path: &str) -> io::Result<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(invalid());
    }
    let path = path.canonicalize()?;
    if !path.is_dir() {
        return Err(invalid());
    }
    Ok(path)
}

fn regular_owned(path: &Path, owner: u32) -> io::Result<File> {
    if !private(&path.symlink_metadata()?, owner, false) {
        return Err(invalid());
    }
    File::open(path)
}

fn private(info: &Metadata, owner: u32, directory: bool) -> bool {
    info.uid() == owner
        && if directory {
            info.is_dir() && info.mode() & 0o022 == 0
        } else {
            info.is_file() && info.mode() & 0o022 == 0
        }
}

fn invalid() -> io::Error {
    io::Error::other("invalid prepared Claude staging")
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn claude_executable() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = ["CLAUDE_CODE_EXECUTABLE", "CLAUDE_CODE_PATH"]
        .into_iter()
        .find_map(|name| std::env::var_os(name).filter(|path| !path.is_empty()))
        .unwrap_or_else(|| "claude".into());
    let executable = Path::new(&executable);
    let resolved = if executable.components().count() > 1 || executable.is_absolute() {
        executable.canonicalize().ok()?
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|path| path.join(executable))
            .find(|path| {
                path.metadata()
                    .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
            })?
            .canonicalize()
            .ok()?
    };
    resolved
        .metadata()
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
        .then_some(resolved)
}

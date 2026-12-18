use super::*;
use std::{
    fs,
    io::{self, Seek},
    path::PathBuf,
    process::{Command, Stdio},
};
use tempfile::TempDir;
const BUSY: Failure = (409, "this chat is already moving");
const OFFLINE: Failure = (409, "that machine is offline or not approved");
const CHANGED: Failure = (409, "the chat changed while it moved");
const INVALID: Failure = (400, "invalid move");
const MISSING: Failure = (404, "no such move");
const DENIED: Failure = (
    403,
    "moves need mesh enrollment on both machines and a forwarded account",
);
const GIT: Failure = (502, "could not prepare the git checkout");
const LIMIT: u64 = 4 << 30;
#[derive(Clone, Default)]
pub(super) struct Moves {
    pending: Arc<Mutex<HashMap<String, Arc<Pending>>>>,
    incoming: Arc<Mutex<HashSet<String>>>,
}
impl Moves {
    pub(super) fn expire(&self, db: &mut Handle, logs: &Runtime) {
        let expired: Vec<_> = self
            .pending
            .lock()
            .unwrap()
            .extract_if(|_, state| state.expires <= Instant::now())
            .collect();
        for (id, state) in expired {
            let result = transaction(db, true, |db| {
                if integer_query(db,b"SELECT last_seq FROM sessions WHERE id=? AND node_id=(SELECT node_id FROM local_node)",&[&text_param(&id)]).map_err(|_|UNAVAILABLE)?==Some(state.seq){notice(db,&id,"move_failed","Move timed out")?;}
                Ok(())
            });
            failure(
                logs,
                "gateway.move_out",
                result.err().map_or("move timed out", |(_, reason)| reason),
            );
        }
    }
}
struct Pending {
    peer: String,
    email: String,
    seq: i64,
    top: PathBuf,
    temporary: TempDir,
    head: String,
    snap: String,
    expires: Instant,
}
#[derive(Serialize, Deserialize)]
struct Offer {
    id: String,
    head: String,
    name: String,
    folder: String,
    #[serde(default)]
    branch: String,
    #[serde(default)]
    origin: String,
    #[serde(default)]
    origin_key: String,
}
#[derive(Serialize, Deserialize)]
struct Ready {
    directory: String,
    worktree_of: String,
    #[serde(default)]
    definition_root: String,
    folder_id: String,
    branch: String,
}
fn read<T: serde::de::DeserializeOwned>(req: &mut Request) -> Result<T, Failure> {
    serde_json::from_reader(req.as_reader().take(BODY_LIMIT)).map_err(|_| INVALID)
}
fn valid(id: &str) -> bool {
    id.starts_with("session-")
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn local(path: &Path) -> bool {
    path.components().all(|p|matches!(p,std::path::Component::Normal(s) if !s.to_string_lossy().eq_ignore_ascii_case(".git")&&!s.to_string_lossy().contains([':', '\\'])))
}
fn mover(g: &mut Gateway, call: &Call) -> Result<(String, String), Failure> {
    let node = peer(g.db, call)?;
    let actor = account(g.db, call)?;
    if actor.email.is_empty() {
        return Err(DENIED);
    }
    Ok((node.into(), actor.email))
}
fn git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, Failure> {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args([
            "-c",
            "core.hooksPath=",
            "-c",
            "user.name=Agentpack",
            "-c",
            "user.email=agentpack@localhost",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .stdin(Stdio::null());
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let output = command.output().map_err(|_| GIT)?;
    if !output.status.success() {
        return Err(GIT);
    }
    Ok(String::from_utf8(output.stdout)
        .map_err(|_| GIT)?
        .trim_end_matches(['\r', '\n'])
        .into())
}
fn notice(db: &mut Handle, id: &str, code: &str, title: &str) -> Result<i64, Failure> {
    let now = state::now_ms().map_err(|_| UNAVAILABLE)?;
    let id = text_param(id);
    let mut seq = integer_query(
        db,
        b"SELECT last_seq FROM sessions WHERE id=? AND node_id=(SELECT node_id
        FROM local_node) AND ended_at>0 AND archived_at=0
        AND closed_at=0",
        &[&id],
    )
    .map_err(|_| UNAVAILABLE)?
    .ok_or(CHANGED)?;
    let payload = json!({"sessionUpdate":"notice","code":code,"title":title,"severity":if code=="move_failed"{"error"}else{"info"}});
    for (kind, payload) in [("notice", payload), ("agent_exit", json!({}))] {
        seq = seq.checked_add(1).ok_or(CHANGED)?;
        let body = json!({"seq":seq,"ts":now,"kind":kind,"payload":payload});
        exec(
            db,
            &[
                b"UPDATE sessions SET last_seq=?,last_event_at=? WHERE id=?",
                &integer(seq),
                &integer(now * 1_000_000),
                &id,
            ],
        )?;
        exec(
            db,
            &[
                b"INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)",
                &id,
                &integer(seq),
                &text_param(&body.to_string()),
            ],
        )?;
    }
    Ok(seq)
}
fn target(db: &mut Handle, node: &str) -> Result<SocketAddr, Failure> {
    if node == mesh::node_id(db)? || !mesh::enrolled(db, node)? {
        return Err(OFFLINE);
    }
    mesh::resolve(db)(node).ok_or(OFFLINE)
}
fn post(db: &mut Handle, to: &str, user: &str, path: &str, body: Value) -> Result<(), Failure> {
    let addr = target(db, to)?;
    let result = lifecycle::local_client(Duration::from_secs(60))
        .post(format!("http://{addr}{path}"))
        .header("X-Agentpack-User", user)
        .header("Content-Type", "application/json")
        .send(body.to_string().as_bytes())
        .map_err(|_| OFFLINE)?;
    match result.status().as_u16() {
        200..=299 => Ok(()),
        404 => Err((
            502,
            "that machine needs an update before it can receive chats",
        )),
        _ => Err((502, "move refused")),
    }
}
fn stop(db: &mut Handle, id: &str, home: &Path) -> Result<(), Failure> {
    let live = |db: &mut Handle| {
        strings(
            db,
            "SELECT id FROM sessions WHERE node_id=(SELECT node_id
            FROM local_node) AND ended_at=0 AND (id=?1 OR parent_id=?1 OR parent_id IN (SELECT
            id FROM sessions WHERE parent_id=?1))",
            &[&text_param(id)],
            1,
        )
        .map_err(|_| UNAVAILABLE)
    };
    let workers = live(db)?;
    if workers.is_empty() {
        return Ok(());
    }
    for row in workers {
        let worker = worker_conversation::WorkerRecord::load(home, &row[0])?;
        let response = lifecycle::local_client(Duration::from_secs(5))
            .post(format!("http://{}/stop", worker.address))
            .header("Authorization", format!("Bearer {}", worker.secret))
            .send_empty()
            .map_err(|_| OFFLINE)?;
        if !response.status().is_success() {
            return Err((502, "could not stop the agent"));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !live(db)?.is_empty() {
        if Instant::now() > deadline {
            return Err((502, "the agent did not stop in time"));
        }
        std::thread::sleep(Duration::from_millis(25))
    }
    Ok(())
}
fn snapshot(
    id: &str,
    dir: &str,
    peer: String,
    email: String,
    seq: i64,
) -> Result<(Pending, Offer), Failure> {
    let directory = fs::canonicalize(dir).map_err(|_| GIT)?;
    let top = PathBuf::from(git(&directory, None, &["rev-parse", "--show-toplevel"])?);
    let folder = directory
        .strip_prefix(&top)
        .map_err(|_| GIT)?
        .to_string_lossy()
        .replace('\\', "/");
    let branch = git(&top, None, &["symbolic-ref", "--short", "HEAD"]).unwrap_or_default();
    let head = match git(&top, None, &["rev-parse", "--verify", "HEAD"]) {
        Ok(head) => head,
        Err(_) if !branch.is_empty() => {
            let tree = git(&top, None, &["mktree"])?;
            git(
                &top,
                None,
                &["commit-tree", &tree, "-m", "Empty base for agentpack move"],
            )?
        }
        Err(e) => return Err(e),
    };
    let temporary = tempfile::tempdir().map_err(|_| GIT)?;
    let index = temporary.path().join("index");
    let run = |args: &[&str]| git(&top, Some(&index), args);
    run(&["read-tree", &head])?;
    run(&["add", "-A"])?;
    let tree = run(&["write-tree"])?;
    let snap = run(&["commit-tree", &tree, "-p", &head, "-m", "Agentpack move"])?;
    let reference = format!("refs/agentpack/moves/{id}");
    git(&top, None, &["update-ref", &reference, &snap, ""])?;
    let file = temporary.path().join("move.bundle");
    let result = git(
        &top,
        None,
        &["bundle", "create", file.to_str().ok_or(GIT)?, &reference],
    );
    git(&top, None, &["update-ref", "-d", &reference, &snap])?;
    result?;
    let name = top.file_name().ok_or(GIT)?.to_string_lossy().into_owned();
    let origin = git(&top, None, &["remote", "get-url", "origin"])
        .ok()
        .filter(|s| safe_origin(s))
        .unwrap_or_default();
    let offer = Offer {
        id: id.into(),
        head: head.clone(),
        folder: if folder.is_empty() {
            ".".into()
        } else {
            folder
        },
        name,
        branch,
        origin_key: projects::checkout::origin_key(
            &lifecycle::home().map_err(|_| UNAVAILABLE)?,
            &origin,
        )
        .unwrap_or_default(),
        origin,
    };
    Ok((
        Pending {
            peer,
            email,
            seq,
            top,
            temporary,
            head,
            snap,
            expires: Instant::now() + Duration::from_secs(1800),
        },
        offer,
    ))
}
fn safe_origin(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|u| {
        u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
    })
}
pub(in crate::gateway) fn start(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize)]
    struct Input {
        to: String,
    }
    let mut prepare = || {
        let id = call.param("id")?;
        let actor = account(g.db, call)?;
        let session =
            saved_sessions::lookup(g.db, &id, false, "")?.ok_or((404, "session not found"))?;
        if !valid(&id)
            || actor.email.is_empty()
            || !session.writable_by_account(
                &actor.email,
                &actor.incarnation,
                call.caller == Caller::Cli,
            )
        {
            return Err(DENIED);
        }
        if session.node_id != mesh::node_id(g.db)?
            || session.transport != "acp"
            || session.directory.is_empty()
            || session.closed_at.is_some()
            || session.archived_at.is_some()
            || integer_query(
                g.db,
                b"SELECT parent_id='' FROM sessions WHERE id=?",
                &[&text_param(&id)],
            )
            .map_err(|_| UNAVAILABLE)?
                != Some(1)
        {
            return Err((
                400,
                "only an open chat of yours in a git repository can move",
            ));
        }
        let input: Input = read(&mut request)?;
        target(g.db, &input.to)?;
        let pending = g.replication.moves.pending.lock().unwrap();
        if pending.contains_key(&id) {
            return Err(BUSY);
        }
        let slot =
            worker_conversation::DispatchSlot::take(&g.replication.streams, 32).ok_or(BUSY)?;
        Ok((id, actor.email, session.directory, input.to, slot))
    };
    let (id, email, dir, to, slot) = match prepare() {
        Ok(v) => v,
        Err(e) => return call.finish(request, Err(e)),
    };
    let pending = g.replication.moves.pending.clone();
    let incoming = g.replication.moves.incoming.clone();
    let logs = g.logs.hook.logs.clone();
    let home = g.archive.home.to_owned();
    if !incoming.lock().unwrap().insert(id.clone()) {
        return call.finish(request, Err(BUSY));
    }
    std::thread::spawn(move || {
        let _slot = slot;
        let result = (|| {
            let mut db = connection().map_err(|_| UNAVAILABLE)?;
            git(Path::new(&dir), None, &["rev-parse", "--show-toplevel"])?;
            stop(&mut db, &id, &home)?;
            let seq = transaction(&mut db, true, |db| {
                notice(db, &id, "moving", &format!("Moving to {to}…"))
            })?;
            let operation = (|| {
                let (state, offer) = snapshot(&id, &dir, to.clone(), email.clone(), seq)?;
                pending.lock().unwrap().insert(id.clone(), Arc::new(state));
                post(&mut db, &to, &email, "/api/mesh/moves", json!(offer))
            })();
            if operation.is_err() {
                pending.lock().unwrap().remove(&id);
                transaction(&mut db, true, |db| {
                    notice(db, &id, "move_failed", "Move failed")
                })?;
            }
            operation
        })();
        incoming.lock().unwrap().remove(&id);
        let reply = match result {
            Ok(()) => json_response(json!({"moving":true}).to_string()),
            Err((status, message)) => {
                failure(&logs, "gateway.move_out", message);
                error(status, message)
            }
        };
        let _ = request.respond(secure_headers(reply, true));
    });
}
fn pending(g: &mut Gateway, call: &Call, consume: bool) -> Result<(String, Arc<Pending>), Failure> {
    let (node, user) = mover(g, call)?;
    let id = call.param("id")?;
    let mut pending = g.replication.moves.pending.lock().unwrap();
    let state = pending
        .get(&id)
        .filter(|s| s.peer == node && s.email == user && s.expires > Instant::now())
        .cloned()
        .ok_or(MISSING)?;
    if consume {
        pending.remove(&id);
    }
    Ok((id, state))
}
pub(in crate::gateway) fn finish(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let failed = call.route.pattern.ends_with("/failed");
    let body: Value = read(request)?;
    let ready = if failed {
        None
    } else {
        Some(serde_json::from_value::<Ready>(body).map_err(|_| INVALID)?)
    };
    let (id, state) = pending(g, call, true)?;
    let param = text_param(&id);
    transaction(g.db, true, |db| {
        if integer_query(
            db,
            b"SELECT last_seq FROM sessions WHERE id=? AND archived_at=0
            AND ended_at>0 AND node_id=(SELECT node_id FROM local_node)",
            &[&param],
        )
        .map_err(|_| UNAVAILABLE)?
            != Some(state.seq)
        {
            return Err(CHANGED);
        }
        if let Some(ready) = ready {
            if ready.folder_id.is_empty()
                || ready.branch.is_empty()
                || ![&ready.directory, &ready.worktree_of]
                    .iter()
                    .all(|s| Path::new(s).is_absolute() || s.as_bytes().get(1..3) == Some(b":\\"))
            {
                return Err(INVALID);
            }
            notice(db, &id, "moved", &format!("Moved to {}", state.peer))?;
            exec(
                db,
                &[
                    b"UPDATE sessions SET node_id=?,directory=?,worktree_of=?,definition_root=?,folder_id=?,agent_session_id='',agent_capabilities=''
                        WHERE id=? AND node_id=(SELECT node_id FROM local_node)",
                    &text_param(&state.peer),
                    &text_param(&ready.directory),
                    &text_param(&ready.worktree_of),
                    &text_param(&ready.definition_root),
                    &text_param(&ready.folder_id),
                    &param,
                ],
            )?;
        } else {
            notice(db, &id, "move_failed", "Move failed")?;
        }
        Ok(())
    })?;
    if !failed {
        worktrees::clean::park_source(g, state.top.clone());
    }
    Ok(json_response(
        if failed {
            json!({"failed":true})
        } else {
            json!({"moved":true})
        }
        .to_string(),
    ))
}

fn includes(st: &Pending) -> Result<Vec<String>, Failure> {
    let mut patterns = String::from(".env\n.env.*\n**/*.local.json\n.claude/settings.local.json\n");
    let config = st.top.join(".worktreeinclude");
    if config.symlink_metadata().is_ok_and(|m| m.is_file()) {
        patterns.push_str(&fs::read_to_string(config).map_err(|_| GIT)?);
    }
    let file = st.temporary.path().join("include-patterns");
    fs::write(&file, patterns).map_err(|_| GIT)?;
    let list = |exclude: &str| {
        git(
            &st.top,
            None,
            &["ls-files", "-z", "--others", "--ignored", exclude],
        )
    };
    let ignored = list("--exclude-standard")?;
    let matching = list(&format!("--exclude-from={}", file.display()))?;
    let names: HashSet<_> = matching.split_terminator('\0').collect();
    Ok(ignored
        .split_terminator('\0')
        .filter(|name| names.contains(name) && local(Path::new(name)))
        .map(String::from)
        .collect())
}
fn lfs(top: &Path, head: &str, snap: &str) -> Result<HashMap<String, u64>, Failure> {
    #[derive(Deserialize)]
    struct Object {
        oid: String,
        size: u64,
    }
    #[derive(Deserialize)]
    struct List {
        files: Option<Vec<Object>>,
    }
    let mut objects = HashMap::new();
    if git(top, None, &["lfs", "version"]).is_err() {
        return Ok(objects);
    }
    for reference in [head, snap] {
        let output = git(
            top,
            None,
            &[
                "-c",
                "lfs.fetchinclude=",
                "-c",
                "lfs.fetchexclude=",
                "lfs",
                "ls-files",
                "--json",
                reference,
            ],
        )?;
        for o in serde_json::from_str::<List>(&output)
            .map_err(|_| GIT)?
            .files
            .unwrap_or_default()
        {
            if !cache::digest(&o.oid) || objects.insert(o.oid, o.size).is_some_and(|s| s != o.size)
            {
                return Err(INVALID);
            }
        }
    }
    Ok(objects)
}
fn object_path(store: &Path, oid: &str) -> PathBuf {
    store.join(&oid[..2]).join(&oid[2..4]).join(oid)
}
fn extra(st: &Pending, objects: bool) -> Result<fs::File, Failure> {
    let mut archive = tar::Builder::new(tempfile::tempfile().map_err(|_| GIT)?);
    archive.follow_symlinks(false);
    if objects {
        let store = st
            .top
            .join(git(&st.top, None, &["rev-parse", "--git-common-dir"])?)
            .join("lfs/objects");
        for (oid, size) in lfs(&st.top, &st.head, &st.snap)? {
            let path = object_path(&store, &oid);
            if !path.exists() {
                continue;
            }
            if !path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == size)
            {
                return Err(GIT);
            }
            archive.append_path_with_name(path, oid).map_err(|_| GIT)?;
        }
    } else {
        let mut remaining = 256u64 << 20;
        for name in includes(st)? {
            let path = st.top.join(&name);
            let meta = path.symlink_metadata().map_err(|_| GIT)?;
            if !meta.is_file() {
                continue;
            }
            remaining = remaining.checked_sub(meta.len()).ok_or(GIT)?;
            archive.append_path_with_name(path, name).map_err(|_| GIT)?;
        }
    }
    let mut file = archive.into_inner().map_err(|_| GIT)?;
    file.rewind().map_err(|_| GIT)?;
    Ok(file)
}
pub(in crate::gateway) fn bundle(g: &mut Gateway, request: Request, call: &Call) {
    let (_, state) = match pending(g, call, false) {
        Ok(st) => st,
        Err(e) => return call.finish(request, Err(e)),
    };
    let query = |name: &str| call.query.iter().any(|(k, v)| k == name && v == "1");
    let objects = query("lfs");
    let extras = objects || query("includes");
    let logs = g.logs.hook.logs.clone();
    let Some(slot) = worker_conversation::DispatchSlot::take(&g.replication.streams, 32) else {
        return call.finish(request, Err(BUSY));
    };
    std::thread::spawn(move || {
        let _slot = slot;
        let file = if extras {
            extra(&state, objects)
        } else {
            fs::File::open(state.temporary.path().join("move.bundle")).map_err(|_| GIT)
        };
        match file {
            Ok(file) => {
                if request.respond(Response::from_file(file)).is_err() {
                    failure(&logs, "gateway.move_bundle", "write bundle")
                }
            }
            Err((status, message)) => {
                failure(&logs, "gateway.move_bundle", message);
                let _ = request.respond(error(status, message));
            }
        }
    });
}
fn folder(root: &Path, sub: &Path) -> Result<PathBuf, Failure> {
    let mut dir = root.to_owned();
    if sub == Path::new(".") {
        return Ok(dir);
    }
    if !local(sub) {
        return Err(INVALID);
    }
    for component in sub {
        dir.push(component);
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && dir.symlink_metadata().is_ok_and(|m| m.is_dir()) => {}
            Err(_) => return Err(GIT),
        }
    }
    Ok(dir)
}
fn unpack(
    input: impl Read,
    root: &Path,
    mut objects: Option<HashMap<String, u64>>,
) -> Result<(), Failure> {
    use sha2::{Digest, Sha256};
    let mut remaining = if objects.is_some() { LIMIT } else { 256 << 20 };
    for entry in tar::Archive::new(input).entries().map_err(|_| INVALID)? {
        let mut entry = entry.map_err(|_| INVALID)?;
        let name = entry.path().map_err(|_| INVALID)?.into_owned();
        if !entry.header().entry_type().is_file() || !local(&name) {
            return Err(INVALID);
        }
        remaining = remaining.checked_sub(entry.size()).ok_or(INVALID)?;
        let path = if let Some(ref mut known) = objects {
            let oid = name.to_str().ok_or(INVALID)?;
            if known.remove(oid) != Some(entry.size()) {
                return Err(INVALID);
            }
            object_path(root, oid)
        } else {
            root.join(&name)
        };
        folder(
            root,
            path.strip_prefix(root)
                .map_err(|_| INVALID)?
                .parent()
                .ok_or(INVALID)?,
        )?;
        let mut file = fs::File::create_new(&path).map_err(|_| GIT)?;
        if io::copy(&mut entry, &mut file).map_err(|_| GIT)? != entry.size() {
            return Err(GIT);
        }
        if objects.is_some() {
            let mut hash = Sha256::new();
            let mut data = fs::File::open(&path).map_err(|_| GIT)?;
            let mut chunk = [0; 65536];
            loop {
                let len = data.read(&mut chunk).map_err(|_| GIT)?;
                if len == 0 {
                    break;
                }
                hash.update(&chunk[..len]);
            }
            if name != Path::new(&hex(&hash.finalize())) {
                return Err(INVALID);
            }
        }
    }
    Ok(())
}
fn checkout(db: &mut Handle, node: &str, email: &str, offer: &Offer) -> Result<Ready, Failure> {
    let addr = target(db, node)?;
    let client = lifecycle::local_client(Duration::from_secs(900));
    let fetch = |query: &str| {
        let response = client
            .get(format!(
                "http://{addr}/api/mesh/moves/{}/bundle?{query}=1",
                offer.id
            ))
            .header("X-Agentpack-User", email)
            .call()
            .map_err(|_| OFFLINE)?;
        if !response.status().is_success() {
            return Err(GIT);
        }
        Ok(response.into_body().into_reader().take(LIMIT + 1))
    };
    let settings = strings(
        db,
        "SELECT value FROM node_settings WHERE node_id=(SELECT node_id
        FROM local_node) AND key='workspace_folder'",
        &[],
        1,
    )
    .map_err(|_| UNAVAILABLE)?;
    let workspace = match settings.first() {
        Some(row) if !row[0].is_empty() => PathBuf::from(&row[0]),
        _ => lifecycle::home().map_err(|_| UNAVAILABLE)?,
    };
    let projects = workspace.join("projects");
    fs::create_dir_all(&projects).map_err(|_| GIT)?;
    let slug: String = offer
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(64)
        .collect();
    let home = lifecycle::home().map_err(|_| UNAVAILABLE)?;
    let origin = if offer.origin_key.is_empty() {
        projects::checkout::origin_key(&home, &offer.origin).unwrap_or_default()
    } else {
        offer.origin_key.clone()
    };
    let (path, reused) = sessions::folders::resolve_checkout(db, &home, &origin, &slug)?;
    let temporary = if reused {
        None
    } else {
        Some(
            tempfile::Builder::new()
                .prefix(&format!("{slug}-"))
                .tempdir_in(&projects)
                .map_err(|_| GIT)?,
        )
    };
    let top = temporary.as_ref().map_or(path.as_path(), |t| t.path());
    let run = |args: &[&str]| git(top, None, args);
    if !reused {
        run(&["init", "-q"])?;
    }
    let mut file = tempfile::NamedTempFile::new().map_err(|_| GIT)?;
    if io::copy(&mut fetch("full")?, &mut file).map_err(|_| GIT)? > LIMIT {
        return Err(INVALID);
    }
    let bundle = file.path().to_str().ok_or(GIT)?;
    run(&["bundle", "verify", bundle])?;
    let exported = format!("refs/agentpack/moves/{}", offer.id);
    let snap = format!("refs/agentpack/incoming/{}", offer.id);
    run(&["fetch", "--no-tags", bundle, &format!("{exported}:{snap}")])?;
    run(&["cat-file", "-e", &format!("{}^{{commit}}", offer.head)])?;
    let objects = lfs(top, &offer.head, &snap)?;
    if !objects.is_empty() {
        let store = top.join(".git/lfs/objects");
        fs::create_dir_all(&store).map_err(|_| GIT)?;
        unpack(fetch("lfs")?, &store, Some(objects))?;
    }
    if !reused {
        run(&["reset", "--hard", &offer.head])?;
        if safe_origin(&offer.origin) {
            run(&["remote", "add", "origin", &offer.origin])?;
        }
    }
    let real = projects::checkout::canonical(top).map_err(|_| GIT)?;
    let worktrees = workspace
        .join("worktrees")
        .join(worktrees::git::project_hash(&real.to_string_lossy()));
    fs::create_dir_all(&worktrees).map_err(|_| GIT)?;
    let linked = tempfile::Builder::new()
        .prefix(&format!("{slug}-"))
        .tempdir_in(worktrees)
        .map_err(|_| GIT)?;
    let root = linked.path();
    let branch = format!(
        "ap/{}",
        root.file_name().and_then(|part| part.to_str()).ok_or(GIT)?
    );
    run(&[
        "worktree",
        "add",
        "-b",
        &branch,
        root.to_str().ok_or(GIT)?,
        &offer.head,
    ])?;
    git(
        root,
        None,
        &[
            "restore",
            &format!("--source={snap}"),
            "--worktree",
            "--",
            ".",
        ],
    )?;
    unpack(fetch("includes")?, root, None)?;
    let directory = folder(root, Path::new(&offer.folder))?;
    let main = folder(top, Path::new(&offer.folder))?;
    let folder_id = worker::os::identity(&directory).map_err(|_| GIT)?;
    let ready = Ready {
        directory: directory.to_string_lossy().into_owned(),
        worktree_of: main.to_string_lossy().into_owned(),
        definition_root: String::new(),
        branch,
        folder_id,
    };
    let _ = run(&["update-ref", "-d", &snap]);
    if let Some(temporary) = temporary {
        let _ = temporary.keep();
    }
    let _ = linked.keep();
    Ok(ready)
}
pub(in crate::gateway) fn receive(
    g: &mut Gateway,
    req: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let (node, email) = mover(g, call)?;
    let offer: Offer = read(req)?;
    if !valid(&offer.id)
        || !(40..=64).contains(&offer.head.len())
        || !offer
            .head
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || offer.name.len() > 255
        || offer.branch.len() > 255
        || offer.folder.is_empty()
        || offer.folder != "." && !local(Path::new(&offer.folder))
        || offer.origin.starts_with('-')
        || offer.origin.contains("::")
        || offer.origin_key.len() > 4096
        || !offer.origin_key.is_empty() && offer.origin.is_empty()
    {
        return Err(INVALID);
    }
    let slot = worker_conversation::DispatchSlot::take(&g.replication.streams, 32).ok_or(BUSY)?;
    let incoming = g.replication.moves.incoming.clone();
    let logs = g.logs.hook.logs.clone();
    if !incoming.lock().unwrap().insert(offer.id.clone()) {
        return Err(BUSY);
    }
    std::thread::spawn(move || {
        let _slot = slot;
        let result = (|| {
            let mut db = connection().map_err(|_| UNAVAILABLE)?;
            let (path, body) = match checkout(&mut db, &node, &email, &offer) {
                Ok(ready) => ("ready", json!(ready)),
                Err((_, reason)) => {
                    failure(&logs, "gateway.move_in", reason);
                    ("failed", json!({"reason":reason}))
                }
            };
            post(
                &mut db,
                &node,
                &email,
                &format!("/api/mesh/moves/{}/{path}", offer.id),
                body,
            )
        })();
        if let Err((_, message)) = result {
            failure(&logs, "gateway.move_in", message)
        }
        incoming.lock().unwrap().remove(&offer.id);
    });
    Ok(Response::from_data(Vec::new()).with_status_code(202))
}

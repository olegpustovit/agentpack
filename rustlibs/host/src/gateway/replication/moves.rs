use super::*;
use std::{
    fs,
    io::{self, Seek},
    path::PathBuf,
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
pub(in crate::gateway) struct Moves {
    pending: Arc<Mutex<HashMap<String, Arc<Pending>>>>,
    active: Arc<Mutex<HashSet<String>>>,
}

pub(in crate::gateway) struct MoveReservation {
    id: String,
    active: Arc<Mutex<HashSet<String>>>,
}

impl Drop for MoveReservation {
    fn drop(&mut self) {
        self.active.lock().unwrap().remove(&self.id);
    }
}

impl Moves {
    pub(in crate::gateway) fn reserve(&self, id: &str) -> Option<MoveReservation> {
        self.active.lock().unwrap().insert(id.to_owned()).then(|| MoveReservation {
            id: id.to_owned(),
            active: self.active.clone(),
        })
    }

    pub(super) fn expire(&self, db: &mut Handle, logs: &Runtime) {
        let expired: Vec<_> = self
            .pending
            .lock()
            .unwrap()
            .extract_if(|_, state| state.expires <= Instant::now())
            .collect();
        for (id, state) in expired {
            let result = transaction(db, true, |db| {
                if integer_query(db,b"SELECT last_seq FROM sessions WHERE id=? AND node_id=(SELECT node_id FROM local_node)",&[&text_param(&id)]).map_err(|_|UNAVAILABLE)?==Some(state.seq){notice(db,&id,"move_failed","Move timed out",None)?;}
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
    commits: u64,
    files: usize,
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
fn mover(g: &mut Gateway, call: &Call) -> Result<(String, lifecycle::LocalAccount), Failure> {
    let node = peer(g.db, call)?;
    let actor = account(g.db, call)?;
    if actor.email.is_empty() {
        return Err(DENIED);
    }
    Ok((node.into(), actor))
}
fn git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, Failure> {
    let mut env = vec![("GIT_LFS_SKIP_SMUDGE", "1")];
    if let Some(index) = index {
        env.push(("GIT_INDEX_FILE", index.to_str().ok_or(GIT)?));
    }
    let mut git_args = vec![
        "-c",
        "core.hooksPath=",
        "-c",
        "user.name=Agentpack",
        "-c",
        "user.email=agentpack@localhost",
    ];
    git_args.extend_from_slice(args);
    worktrees::git::run_env(dir, Duration::from_secs(90), &env, &git_args)
        .map(|out| out.trim_end_matches(['\r', '\n']).to_owned())
        .map_err(|_| GIT)
}
fn notice(db: &mut Handle, id: &str, code: &str, title: &str, detail: Option<&str>) -> Result<i64, Failure> {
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
    let mut payload = json!({"sessionUpdate":"notice","code":code,"title":title,"severity":if code=="move_failed"{"error"}else{"info"}});
    if let Some(detail) = detail {
        payload["description"] = detail.into();
    }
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
    let snap = if run(&["show", "-s", "--format=%T", &head])? == tree {
        head.clone()
    } else {
        run(&["commit-tree", &tree, "-p", &head, "-m", "Agentpack move"])?
    };
    let name = top.file_name().ok_or(GIT)?.to_string_lossy().into_owned();
    let origin = git(&top, None, &["remote", "get-url", "origin"])
        .ok()
        .and_then(|raw| move_origin(&raw))
        .unwrap_or_default();
    let base = if origin.is_empty() {
        None
    } else {
        [
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
            "refs/remotes/origin/master",
        ]
        .into_iter()
        .find_map(|reference| git(&top, None, &["rev-parse", "-q", "--verify", reference]).ok())
        .and_then(|oid| git(&top, None, &["merge-base", &head, &oid]).ok())
    };
    let revision = base
        .as_deref()
        .map_or_else(|| head.clone(), |base| format!("{base}..{head}"));
    let commits = git(&top, None, &["rev-list", "--count", &revision])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_default();
    let list = match &base {
        Some(base) => git(&top, None, &["diff", "--name-only", "-z", base, &snap]),
        None => git(&top, None, &["ls-tree", "-r", "--name-only", "-z", &snap]),
    };
    let files = list.map_or(0, |names| names.split_terminator('\0').count());
    let reference = format!("refs/agentpack/moves/{id}");
    git(&top, None, &["update-ref", &reference, &snap, ""])?;
    let result = (|| {
        let file = temporary.path().join("move.bundle");
        git(
            &top,
            None,
            &["bundle", "create", file.to_str().ok_or(GIT)?, &reference],
        )?;
        if let Some(base) = base.filter(|base| base != &snap) {
            let file = temporary.path().join("move-thin.bundle");
            git(
                &top,
                None,
                &[
                    "bundle",
                    "create",
                    file.to_str().ok_or(GIT)?,
                    &reference,
                    &format!("^{base}"),
                ],
            )?;
        }
        Ok::<_, Failure>(())
    })();
    git(&top, None, &["update-ref", "-d", &reference, &snap])?;
    result?;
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
            commits,
            files,
            expires: Instant::now() + Duration::from_secs(1800),
        },
        offer,
    ))
}
fn scp_origin(raw: &str) -> bool {
    let Some((address, path)) = raw.split_once(':') else {
        return false;
    };
    let (user, host) = address.split_once('@').unwrap_or(("", address));
    host.len() > 1
        && ssh_host(host)
        && ssh_user(user)
        && !path.is_empty()
        && !path.starts_with(':')
        && !path.starts_with("//")
        && !path.contains(char::is_control)
}

fn ssh_host(host: &str) -> bool {
    !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn ssh_user(user: &str) -> bool {
    !user.starts_with('-')
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

fn move_origin(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if scp_origin(raw) {
        return Some(raw.into());
    }
    let mut origin = if Path::new(raw).is_absolute() {
        url::Url::from_file_path(raw).ok()?
    } else {
        url::Url::parse(raw).ok()?
    };
    if origin.scheme() == "ssh" {
        origin.set_password(None).ok()?;
    } else if matches!(origin.scheme(), "http" | "https") {
        origin.set_password(None).ok()?;
        origin.set_username("").ok()?;
    }
    origin.set_query(None);
    origin.set_fragment(None);
    safe_origin(origin.as_str()).then(|| origin.into())
}

fn safe_origin(raw: &str) -> bool {
    if Path::new(raw).is_absolute() {
        return !projects::protected::background_read_blocked(Path::new(raw));
    }
    scp_origin(raw)
        || url::Url::parse(raw).is_ok_and(|url| {
            (url.username().is_empty() || url.scheme() == "ssh" && ssh_user(url.username()))
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && match url.scheme() {
                    "http" | "https" => url.host_str().is_some(),
                    "ssh" => {
                        url.host_str().is_some_and(ssh_host)
                            && !url.path().trim_matches('/').is_empty()
                    }
                    "file" => url
                        .to_file_path()
                        .is_ok_and(|path| !projects::protected::background_read_blocked(&path)),
                    _ => false,
                }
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
    let logs = g.logs.hook.logs.clone();
    let home = g.archive.home.to_owned();
    let Some(reservation) = g.replication.moves.reserve(&id) else {
        return call.finish(request, Err(BUSY));
    };
    std::thread::spawn(move || {
        let _slot = slot;
        let setup = (|| {
            let mut db = connection().map_err(|_| UNAVAILABLE)?;
            git(Path::new(&dir), None, &["rev-parse", "--show-toplevel"])?;
            stop(&mut db, &id, &home)?;
            let seq = transaction(&mut db, true, |db| {
                notice(db, &id, "moving", &format!("Moving to {to}…"), None)
            })?;
            Ok((db, seq))
        })();
        let (mut db, seq) = match setup {
            Ok(state) => state,
            Err((status, message)) => {
                drop(reservation);
                failure(&logs, "gateway.move_out", message);
                let _ = request.respond(secure_headers(error(status, message), true));
                return;
            }
        };
        let _ = request.respond(secure_headers(json_response(json!({"moving":true}).to_string()), true));
        let result = (|| {
            let (state, offer) = snapshot(&id, &dir, to.clone(), email.clone(), seq)?;
            pending.lock().unwrap().insert(id.clone(), Arc::new(state));
            post(&mut db, &to, &email, "/api/mesh/moves", json!(offer))
        })();
        if let Err((_, message)) = result {
            failure(&logs, "gateway.move_out", message);
            pending.lock().unwrap().remove(&id);
            if let Err((_, reason)) = transaction(&mut db, true, |db| {
                notice(db, &id, "move_failed", "Move failed", Some(message))
            }) {
                failure(&logs, "gateway.move_out", reason);
            }
        }
        drop(reservation);
    });
}
fn pending(g: &mut Gateway, call: &Call, consume: bool) -> Result<(String, Arc<Pending>), Failure> {
    let (node, user) = mover(g, call)?;
    let id = call.param("id")?;
    let mut pending = g.replication.moves.pending.lock().unwrap();
    let state = pending
        .get(&id)
        .filter(|s| s.peer == node && s.email == user.email && s.expires > Instant::now())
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
            let local = mesh::node_id(db)?;
            let label = |db: &mut Handle, id: &str| {
                strings(db, "SELECT name FROM mesh_nodes WHERE node_id=?", &[&text_param(id)], 1)
                    .ok().and_then(|mut rows| rows.pop()).and_then(|mut row| row.pop())
                    .filter(|name| !name.is_empty()).unwrap_or_else(|| id.into())
            };
            let title = format!("Moved from {} to {}", label(db, &local), label(db, &state.peer));
            let detail = format!("{} · {} commit{} · {} changed file{}", ready.branch, state.commits,
                if state.commits == 1 { "" } else { "s" }, state.files, if state.files == 1 { "" } else { "s" });
            notice(db, &id, "moved", &title, Some(&detail))?;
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
            notice(db, &id, "move_failed", "Move failed", None)?;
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
fn lfs(top: &Path, head: &str, snap: &str) -> Result<(HashMap<String, u64>, bool), Failure> {
    #[derive(Deserialize)]
    struct Object {
        #[serde(default)]
        name: String,
        oid: String,
        size: u64,
    }
    #[derive(Deserialize)]
    struct List {
        files: Option<Vec<Object>>,
    }
    let mut objects = HashMap::new();
    let mut pending = HashMap::new();
    for (committed, reference) in [(true, head), (false, snap)] {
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
            if !cache::digest(&o.oid)
                || objects.insert(o.oid.clone(), o.size).is_some_and(|s| s != o.size)
            {
                return Err(INVALID);
            }
            if committed {
                pending.insert(o.name, o.oid);
            } else if !o.name.is_empty()
                && !o.name.contains('\u{fffd}')
                && pending.get(&o.name).is_some_and(|oid| *oid != o.oid)
            {
                pending.remove(&o.name);
            }
        }
    }
    // The dirty restore smudges changed pointers. Only the rest need an explicit checkout.
    Ok((objects, !pending.is_empty()))
}
fn lfs_storage(top: &Path) -> Result<PathBuf, Failure> {
    git(top, None, &["lfs", "env"])?
        .lines()
        .find_map(|line| {
            line.strip_prefix("LocalMediaDir=")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        })
        .ok_or(GIT)
}

fn object_path(store: &Path, oid: &str) -> PathBuf {
    store.join(&oid[..2]).join(&oid[2..4]).join(oid)
}
fn extra(st: &Pending, objects: bool) -> Result<fs::File, Failure> {
    let mut archive = tar::Builder::new(tempfile::tempfile().map_err(|_| GIT)?);
    archive.follow_symlinks(false);
    if objects {
        let store = lfs_storage(&st.top)?;
        let (objects, _) = lfs(&st.top, &st.head, &st.snap)?;
        for (oid, size) in objects {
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
    let full = query("full");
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
            let root = state.temporary.path();
            let thin = if full { None } else { fs::File::open(root.join("move-thin.bundle")).ok() };
            thin.map_or_else(|| fs::File::open(root.join("move.bundle")).map_err(|_| GIT), Ok)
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
        if objects.is_some() {
            let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or(INVALID)?).map_err(|_| GIT)?;
            if io::copy(&mut entry, &mut file).map_err(|_| GIT)? != entry.size() {
                return Err(GIT);
            }
            file.rewind().map_err(|_| GIT)?;
            let mut hash = Sha256::new();
            let mut chunk = [0; 65536];
            loop {
                let len = file.read(&mut chunk).map_err(|_| GIT)?;
                if len == 0 {
                    break;
                }
                hash.update(&chunk[..len]);
            }
            if name != Path::new(&hex(&hash.finalize())) {
                return Err(INVALID);
            }
            file.persist(&path).map_err(|_| GIT)?;
        } else {
            let mut file = fs::File::create_new(&path).map_err(|_| GIT)?;
            if io::copy(&mut entry, &mut file).map_err(|_| GIT)? != entry.size() {
                return Err(GIT);
            }
        }
    }
    Ok(())
}
fn checkout(
    db: &mut Handle,
    node: &str,
    account: &lifecycle::LocalAccount,
    offer: &Offer,
    trace: Arc<Mutex<obs::Event>>,
) -> Result<Ready, Failure> {
    let addr = target(db, node)?;
    let client = lifecycle::local_client(Duration::from_secs(900));
    let fetch = |query: &str| {
        let suffix = if query.is_empty() {
            String::new()
        } else {
            format!("?{query}=1")
        };
        let response = client
            .get(format!(
                "http://{addr}/api/mesh/moves/{}/bundle{suffix}",
                offer.id
            ))
            .header("X-Agentpack-User", &account.email)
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
    worktrees::files::private_dir(&projects).map_err(|_| GIT)?;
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
    let existing = if !origin.is_empty() {
        let (path, reused) = sessions::folders::resolve_checkout(db, &home, &origin, &slug)?;
        reused.then_some(path)
    } else {
        None
    };
    let reused = existing.is_some();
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
    let top = existing.as_deref().or_else(|| temporary.as_ref().map(TempDir::path)).ok_or(GIT)?;
    let run = |args: &[&str]| git(top, None, args);
    let token = credentials::git_identities::move_github_token(
        db,
        &home,
        account,
        node,
        &offer.id,
        &offer.origin,
        trace,
    )
    .map_err(|_| (502, "could not load the account’s Git identity"))?;
    let cloned = !reused
        && safe_origin(&offer.origin)
        && worktrees::git::run_github(
            &projects,
            Duration::from_secs(120),
            &token,
            &offer.origin,
            &[
                "clone",
                "--quiet",
                "--no-checkout",
                "--",
                &offer.origin,
                top.to_str().ok_or(GIT)?,
            ],
        )
        .is_ok();
    if !reused && !cloned {
        run(&["init", "-q"])?;
    }
    let mut file = tempfile::NamedTempFile::new().map_err(|_| GIT)?;
    let download = |file: &mut tempfile::NamedTempFile, query| {
        file.as_file_mut().set_len(0).map_err(|_| GIT)?;
        file.rewind().map_err(|_| GIT)?;
        if io::copy(&mut fetch(query)?, file).map_err(|_| GIT)? > LIMIT {
            return Err(INVALID);
        }
        Ok(())
    };
    let bundle = file.path().to_str().ok_or(GIT)?.to_owned();
    let exported = format!("refs/agentpack/moves/{}", offer.id);
    let snap = format!("refs/agentpack/incoming/{}", offer.id);
    let import = || run(&["fetch", "--no-tags", &bundle, &format!("+{exported}:{snap}")]);
    let outcome = (|| {
        download(&mut file, "")?;
        let mut imported = import();
        if imported.is_err() && reused && safe_origin(&offer.origin) {
            if let Ok(remote) = run(&["remote", "get-url", "origin"]) {
                if safe_origin(&remote)
                    && projects::checkout::origin_key(&home, &remote)
                        == projects::checkout::origin_key(&home, &offer.origin)
                    && worktrees::git::run_github(top, Duration::from_secs(90), &token, &remote,
                        &["fetch", "--quiet", "origin"]).is_ok()
                {
                    imported = import();
                }
            }
        }
        if imported.is_err() {
            download(&mut file, "full")?;
            import()?;
        }
        run(&["cat-file", "-e", &format!("{}^{{commit}}", offer.head)])?;
        let (store, objects) = std::thread::scope(|scope| {
            let storage = scope.spawn(|| lfs_storage(top));
            let objects = lfs(top, &offer.head, &snap);
            (storage.join().unwrap_or(Err(GIT)), objects)
        });
        let (objects, checkout_linked) = match objects {
            Err(_) if store.is_err() && run(&["lfs", "version"]).is_err() => (HashMap::new(), false),
            result => result?,
        };
        let has_lfs = !objects.is_empty();
        if has_lfs {
            let store = store?;
            fs::create_dir_all(&store).map_err(|_| GIT)?;
            unpack(fetch("lfs")?, &store, Some(objects))?;
        }
        if !reused {
            run(&["reset", "--hard", if cloned { "HEAD" } else { &offer.head }])?;
            if !cloned && safe_origin(&offer.origin) {
                run(&["remote", "add", "origin", &offer.origin])?;
            }
        }
        let real = projects::checkout::canonical(top).map_err(|_| GIT)?;
        let worktrees = workspace
            .join("worktrees")
            .join(worktrees::git::project_hash(&real.to_string_lossy()));
        worktrees::files::private_dir(&worktrees).map_err(|_| GIT)?;
        // Each checkout has its own worktree and index. The LFS objects are already verified.
        let (worktree, primary_lfs) = std::thread::scope(|scope| {
            let primary = (!reused && has_lfs).then(|| scope.spawn(|| run(&["lfs", "checkout"])));
            let worktree = add_worktree(top, &worktrees, offer);
            let primary = primary.map(|job| job.join().unwrap_or(Err(GIT))).transpose();
            (worktree, primary)
        });
        let (root, branch, new_branch) = worktree?;
        let prepared = (|| {
            primary_lfs?;
            if checkout_linked {
                git(&root, None, &["lfs", "checkout"])?;
            }
            if run(&["rev-parse", &snap])? != offer.head {
                let args = [
                    "restore",
                    &format!("--source={snap}"),
                    "--worktree",
                    "--",
                    ".",
                ];
                if has_lfs {
                    worktrees::git::run_env(
                        &root,
                        Duration::from_secs(90),
                        &[("GIT_LFS_SKIP_SMUDGE", "0")],
                        &args,
                    )
                    .map_err(|_| GIT)?;
                } else {
                    git(&root, None, &args)?;
                }
            }
            if !reused || !worktrees::files::copy_includes(top, &root).map_err(|_| GIT)? {
                unpack(fetch("includes")?, &root, None)?;
            }
            let directory = folder(&root, Path::new(&offer.folder))?;
            let main = fs::canonicalize(top.join(&offer.folder))
                .ok()
                .filter(|path| path.starts_with(top) && path.is_dir())
                .unwrap_or_else(|| top.to_owned());
            let folder_id = worker::os::identity(&directory).map_err(|_| GIT)?;
            Ok(Ready {
                directory: directory.to_string_lossy().into_owned(),
                worktree_of: main.to_string_lossy().into_owned(),
                definition_root: worktrees::definition_root_for(db, &main.to_string_lossy()),
                branch: branch.clone(),
                folder_id,
            })
        })();
        if prepared.is_err() {
            if let Some(root) = root.to_str() {
                if run(&["worktree", "remove", "--force", root]).is_ok() && new_branch {
                    let _ = run(&["branch", "-D", &branch]);
                }
            }
        }
        prepared
    })();
    let _ = run(&["update-ref", "-d", &snap]);
    let ready = outcome?;
    if let Some(temporary) = temporary {
        let _ = temporary.keep();
    }
    Ok(ready)
}

fn add_worktree(
    top: &Path,
    root: &Path,
    offer: &Offer,
) -> Result<(PathBuf, String, bool), Failure> {
    let slug = worktrees::git::worktree_slug(offer.branch.trim_start_matches("ap/"));
    let slug = if slug.is_empty() {
        format!("session-{}", &offer.head[..6])
    } else {
        slug
    };
    let mut active = None;
    for n in 1..=50 {
        let name = if n == 1 {
            slug.clone()
        } else {
            format!("{slug}-{n}")
        };
        let branch = format!("ap/{name}");
        let path = root.join(name);
        if !path
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            continue;
        }
        let checkout = path.to_str().ok_or(GIT)?;
        let exists = git(
            top,
            None,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok();
        if exists {
            if active.get_or_insert_with(|| worktrees::git::list(top).unwrap_or_default()).iter().any(|entry| entry.branch == branch)
                || git(
                    top,
                    None,
                    &["merge-base", "--is-ancestor", &branch, &offer.head],
                )
                .is_err()
            {
                continue;
            }
            git(top, None, &["worktree", "add", checkout, &branch])?;
            if let Err(failure) = git(&path, None, &["merge", "--quiet", "--ff-only", &offer.head])
            {
                let _ = git(top, None, &["worktree", "remove", "--force", checkout]);
                return Err(failure);
            }
        } else {
            git(
                top,
                None,
                &["worktree", "add", "-b", &branch, checkout, &offer.head],
            )?;
        }
        return Ok((path, branch, !exists));
    }
    Err((409, "no free branch name for this worktree"))
}
pub(in crate::gateway) fn receive(
    g: &mut Gateway,
    req: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let (node, account) = mover(g, call)?;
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
    if !worktrees::git::available() {
        return Err((503, "git is not installed on this machine"));
    }
    let slot = worker_conversation::DispatchSlot::take(&g.replication.streams, 32).ok_or(BUSY)?;
    let logs = g.logs.hook.logs.clone();
    let reservation = g.replication.moves.reserve(&offer.id).ok_or(BUSY)?;
    let parent = {
        let current = g.logs.hook.current.borrow();
        let event = current.lock().unwrap();
        format!("00-{}-{}-01", event.trace_id, event.span_id)
    };
    std::thread::spawn(move || {
        let _slot = slot;
        let mut event = obs::Event::new(&logs.node, "gateway", "background", "gateway.move_in", &parent);
        event.session_id = offer.id.clone();
        let trace = Arc::new(Mutex::new(event));
        let result = (|| {
            let mut db = connection().map_err(|_| UNAVAILABLE)?;
            let (path, body) = match checkout(&mut db, &node, &account, &offer, trace.clone()) {
                Ok(ready) => ("ready", json!(ready)),
                Err((_, reason)) => {
                    trace.lock().unwrap().fail(reason);
                    ("failed", json!({"reason":reason}))
                }
            };
            post(
                &mut db,
                &node,
                &account.email,
                &format!("/api/mesh/moves/{}/{path}", offer.id),
                body,
            )
        })();
        if let Err((_, message)) = result {
            trace.lock().unwrap().fail(message);
        }
        logs.record(trace.lock().unwrap().clone());
        drop(reservation);
    });
    Ok(Response::from_data(Vec::new()).with_status_code(202))
}

#[cfg(test)]
#[test]
fn move_ssh_origins() {
    for raw in [
        "git@fixture.invalid:owner/repo.git",
        "ssh://git@fixture.invalid:443/owner/repo.git",
    ] {
        assert_eq!(move_origin(raw).as_deref(), Some(raw));
        assert!(safe_origin(raw));
    }
    let raw = "ssh://git:password@fixture.invalid/owner/repo.git";
    assert!(!safe_origin(raw));
    assert_eq!(
        move_origin(raw).as_deref(),
        Some("ssh://git@fixture.invalid/owner/repo.git")
    );
    for raw in [
        "ext::fixture",
        "git@-fixture.invalid:owner/repo.git",
        "-o@fixture.invalid:repo",
        "dir/file:repo",
        "ssh://-o@fixture.invalid/repo",
    ] {
        assert!(!safe_origin(raw), "{raw}");
    }
}

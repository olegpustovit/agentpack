// Folder routes for the New session sheet.
use super::*;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

// POST /api/folders creates one folder under an absolute parent.
pub(in crate::gateway) fn create(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let result = create_folder(request, call);
    if let Err((_, message)) = &result {
        g.logs.hook.fail_msg(message);
    }
    result
}

fn create_folder(request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    // session.Actor.CanStartNewFolder
    let browser = match call.caller {
        Caller::Browser => true,
        Caller::Peer { forwarded, account } => forwarded && account,
        _ => false,
    };
    if !browser {
        return Err((403, "A browser account is required to create folders."));
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        parent: String,
        #[serde(default)]
        name: String,
    }
    let input: Option<Input> = read_input(request)?;
    let Input { parent, name } = input.unwrap_or(Input {
        parent: String::new(),
        name: String::new(),
    });
    if !Path::new(&parent).is_absolute() || parent.contains('\0') {
        return Err((400, "folder path must be absolute"));
    }
    let invalid_windows = cfg!(windows)
        && (name.trim_end_matches(['.', ' ']) != name
            || name.contains(['<', '>', '"', '|', '?', '*']));
    if name.trim().is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', '\0'])
        || invalid_windows
    {
        return Err((400, "Enter a single folder name."));
    }
    let path = Path::new(&parent).join(&name);
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(&path) {
        Ok(()) => {
            let path = paths::clean(&path.to_string_lossy());
            let body = serde_json::to_string(&serde_json::json!({ "path": path }))
                .map_err(|_| UNAVAILABLE)?;
            Ok(json_response(saved_sessions::escape_json(&body) + "\n"))
        }
        Err(e) => Err(match e.kind() {
            std::io::ErrorKind::AlreadyExists => (409, "That name is already in use."),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
                (404, "Parent folder not found.")
            }
            std::io::ErrorKind::PermissionDenied => (403, "Parent folder is inaccessible."),
            _ => (500, "Couldn't create the folder."),
        }),
    }
}

const READ_TIMEOUT: Duration = Duration::from_secs(2);
pub(in crate::gateway) const SCAN_TIMEOUT: Duration = Duration::from_secs(30);
const CHECKOUT_TIMEOUT: Duration = Duration::from_secs(4);
const DISCOVERY_TTL: Duration = Duration::from_secs(600);
const MAX_ENTRIES: usize = 1000;
static FOLDER_READS: std::sync::LazyLock<Arc<std::sync::atomic::AtomicUsize>> =
    std::sync::LazyLock::new(Default::default);
static FOUND: Mutex<Option<(Instant, BTreeSet<PathBuf>, Vec<Value>)>> = Mutex::new(None);
static DISCOVERED: Mutex<Option<(Instant, Arc<[projects::rows::Recent]>)>> = Mutex::new(None);

pub(in crate::gateway) fn invalidate_discovery() {
    FOUND.lock().unwrap_or_else(|poison| poison.into_inner()).take();
    DISCOVERED.lock().unwrap_or_else(|poison| poison.into_inner()).take();
}

#[derive(serde::Serialize)]
struct Entry {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    git: String,
    pack: bool,
    hidden: bool,
}

// readFolders: the read runs off the handler, bounded by a timeout and a few slots, because the
// OS cannot cancel a directory read on a slow mount.
pub(in crate::gateway) fn read_off_handler(
    g: &mut Gateway,
    request: Request,
    call: &Call,
    timeout: Duration,
    slots: &'static std::sync::LazyLock<Arc<std::sync::atomic::AtomicUsize>>,
    limit: usize,
    read: impl FnOnce(&mut Handle, &Path, &mut crate::state::obs::Event) -> Result<Value, Failure>
        + Send
        + 'static,
) {
    let Some(slot) = worker_conversation::DispatchSlot::take(slots, limit) else {
        g.logs.hook.fail_msg("Folder read timed out.");
        return call.finish(request, Err((504, "Folder read timed out.")));
    };
    let home = g.archive.home.to_owned();
    let logs = g.logs.hook.logs();
    let trace = g.logs.hook.current.borrow().lock().unwrap().trace_id.clone();
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("folders".into())
        .spawn(move || {
            let _slot = slot;
            let mut event = crate::state::obs::Event::new(
                &logs.node,
                "gateway",
                "background",
                "gateway.folders",
                "",
            );
            event.trace_id = trace;
            let result = connection()
                .map_err(|_| UNAVAILABLE)
                .and_then(|mut db| read(&mut db, &home, &mut event));
            if let Err((500.., message)) = &result {
                event.fail(message);
            }
            if event.level == "error" {
                logs.record(event);
            }
            let _ = send.send(result);
        });
    if spawned.is_err() {
        return call.finish(request, Err(UNAVAILABLE));
    }
    let respond = call.responder();
    let event = Arc::clone(&g.logs.hook.current.borrow());
    // The handler waits off the receiver thread, so a slow mount never blocks the gateway.
    let _ = std::thread::Builder::new()
        .name("folders-wait".into())
        .spawn(move || {
            let result = match receive.recv_timeout(timeout) {
                Ok(Ok(value)) => Ok(json_response(
                    saved_sessions::escape_json(&value.to_string()) + "\n",
                )),
                Ok(Err(failure)) => Err(failure),
                Err(_) => Err((504, "Folder read timed out.")),
            };
            if let Err((_, message)) = result {
                event.lock().unwrap().fail(message);
            }
            respond(request, result);
        });
}

fn folder_failure(e: &std::io::Error) -> Failure {
    match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
            (404, "Folder not found.")
        }
        std::io::ErrorKind::PermissionDenied => (403, "Folder is inaccessible."),
        _ => (500, "Couldn't read folders."),
    }
}

pub(in crate::gateway) fn project_files(
    g: &mut Gateway,
    request: Request,
    call: &Call,
    read: impl FnOnce(&mut Handle, &Path, Instant) -> Result<Value, Failure> + Send + 'static,
) {
    let deadline = Instant::now() + READ_TIMEOUT;
    read_off_handler(
        g,
        request,
        call,
        READ_TIMEOUT,
        &FOLDER_READS,
        4,
        move |db, home, _| read(db, home, deadline),
    );
}

// GET /api/folders?path= lists a folder's subfolders (at most 1,000) and its project row.
pub(in crate::gateway) fn list(g: &mut Gateway, request: Request, call: &Call) {
    let path = call.arg("path").unwrap_or_default().to_owned();
    let view = match call.arg("view") {
        Some("summary") => "summary",
        Some("project") => "project",
        _ => "legacy",
    };
    read_off_handler(
        g,
        request,
        call,
        READ_TIMEOUT,
        &FOLDER_READS,
        4,
        move |db, home, event| list_folder(db, home, &path, view, event),
    );
}

fn list_folder(
    db: &mut Handle,
    home: &Path,
    path: &str,
    view: &str,
    event: &mut crate::state::obs::Event,
) -> Result<Value, Failure> {
    let path = if path == "~" || path.starts_with("~/") {
        let user = std::env::var("HOME").map_err(|_| (500, "Couldn't read folders."))?;
        format!("{user}{}", &path[1..])
    } else {
        path.to_owned()
    };
    if !Path::new(&path).is_absolute() {
        return Err((400, "folder path must be absolute"));
    }
    // shortcut: a Windows drive list for an empty path arrives with the Windows folder sheet.
    let path = paths::clean(&path);
    let meta = std::fs::metadata(&path).map_err(|e| folder_failure(&e))?;
    if !meta.is_dir() {
        return Err((404, "Folder not found."));
    }
    let children = std::fs::read_dir(&path).map_err(|e| folder_failure(&e))?;
    let row = if view == "summary" {
        Value::Null
    } else {
        folder_project(db, home, &path, view == "legacy", event)?
    };
    if view == "project" {
        return Ok(serde_json::json!({"path":path,"row":row,"entries":[]}));
    }
    let mut names: Vec<_> = children.flatten().collect();
    names.sort_by_key(|e| e.file_name());
    let mut entries = Vec::new();
    let mut truncated = false;
    // Branch names are a hint: on a busy machine the folders arrive without them, not too late.
    let branches = Instant::now() + READ_TIMEOUT / 4;
    for entry in names {
        let child = Path::new(&path).join(entry.file_name());
        let kind = entry
            .file_type()
            .map_err(|_| (500, "Couldn't read folders."))?;
        let deferred = paths::requires_user_access(&child);
        if !kind.is_dir() && !(kind.is_symlink() && (deferred || child.is_dir())) {
            continue;
        }
        if entries.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let mut item = Entry {
            hidden: name.starts_with('.'),
            name,
            git: String::new(),
            pack: false,
        };
        if !deferred {
            item.pack = marker(&child, "agentpack.toml");
            if view == "legacy" && Instant::now() < branches && marker(&child, ".git") && worktrees::git::available() {
                item.git =
                    worktrees::git::line(&child, &["symbolic-ref", "--quiet", "--short", "HEAD"])
                        .unwrap_or_default();
            }
        }
        entries.push(item);
    }
    let parent = Path::new(&path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|p| *p != path)
        .unwrap_or_default();
    Ok(
        serde_json::json!({ "path": path, "parent": parent, "row": row, "entries": entries, "truncated": truncated }),
    )
}

fn folder_project(
    db: &mut Handle,
    home: &Path,
    path: &str,
    full_git: bool,
    event: &mut crate::state::obs::Event,
) -> Result<Value, Failure> {
    let identity = presence::folder_id(Path::new(path)).map_err(|e| folder_failure(&e))?;
    let node = mesh::node_id(db)?;
    // The browsed folder's own launches, when its identity still matches; else the folder itself.
    let mut folders = recent_launches(db, &node, Some(path))?;
    folders.retain(|f| f.folder_id() == identity);
    if folders.is_empty() {
        folders.push(projects::rows::Recent::folder(
            path.into(),
            identity,
        ));
    }
    let forgotten = projects::rows::forgotten(db, &node)?;
    let rows = projects::rows::rows_for(
        db,
        home,
        &node,
        &folders,
        &forgotten,
        Some(path.into()),
        false,
        full_git,
        event,
    )?;
    let mut row = rows.into_iter().next().unwrap_or(Value::Null);
    if row["error"].as_str().is_some_and(|e| !e.is_empty()) {
        event.fail("couldn't read folder package contents");
        row["error"] = "Folder package contents are unavailable.".into();
    }
    Ok(row)
}

// backgroundFolderMarker: never stat inside a privacy-protected folder unasked.
fn marker(dir: &Path, name: &str) -> bool {
    let path = dir.join(name);
    !paths::requires_user_access(&path) && path.symlink_metadata().is_ok()
}

// The node's latest launch per folder, harness and mode (network.RecentIn), as project-row inputs.
pub(in crate::gateway) fn recent_launches(
    db: &mut Handle,
    node: &str,
    directory: Option<&str>,
) -> Result<Vec<projects::rows::Recent>, Failure> {
    let mut recent = Vec::new();
    let sql = b"SELECT json_object('directory',directory,'harness',harness,'mode',mode,'last_used',last_used,'folder_id',folder_id,'project_key',project_key,'project_origin',project_origin,'worktree_of',worktree_of) FROM (SELECT *,row_number() OVER (PARTITION BY directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank FROM sessions WHERE node_id=? AND hidden=0 AND transport<>'shell' AND directory<>'' AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0) WHERE rank=1 AND (?2 IS NULL OR directory=?2) ORDER BY last_used DESC,id DESC LIMIT 100";
    let filter = directory.map_or(vec![5], text_param);
    bound_rows(
        db,
        DB_PREPARE,
        sql,
        &[&text_param(node), &filter],
        1,
        |row| {
            recent
                .push(serde_json::from_str(&db_string(row)?).map_err(|_| "invalid recent folder")?);
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    Ok(recent)
}

// GET /api/folders/found: projects discovered under the home folder that no recent launch covers.
pub(in crate::gateway) fn found(g: &mut Gateway, request: Request, call: &Call) {
    static SLOTS: std::sync::LazyLock<Arc<std::sync::atomic::AtomicUsize>> =
        std::sync::LazyLock::new(Default::default);
    let summary = call.arg("view") == Some("summary");
    read_off_handler(
        g,
        request,
        call,
        SCAN_TIMEOUT,
        &SLOTS,
        1,
        move |db, home, event| {
            let user = std::env::home_dir().ok_or(UNAVAILABLE)?;
            let node = mesh::node_id(db)?;
            let forgotten = projects::rows::forgotten(db, &node)?;
            let recent = recent_launches(db, &node, None)?;
            if summary {
                return Ok(Value::Array(found_summaries(&user, home, &recent, &forgotten)));
            }
            // Discovery is cached for ten minutes, or until a checkout is forgotten or restored.
            let mut found = FOUND.lock().unwrap_or_else(|poison| poison.into_inner());
            let rows = match &*found {
                Some((at, seen, rows)) if at.elapsed() < DISCOVERY_TTL && *seen == forgotten => {
                    rows.clone()
                }
                _ => {
                    let mut discovered = discover(&user, home);
                    // The project list leaves out plain folders, used ones too.
                    for used in &recent {
                        let path = used.directory();
                        if projects::checkout::definition(path) == (None, None) && !discovered.iter().any(|known| known.directory() == path) {
                            discovered.push(projects::rows::Recent::plain(path.to_owned(), used.folder_id().to_owned()));
                        }
                    }
                    let rows = projects::rows::rows_for(
                        db,
                        home,
                        &node,
                        &discovered,
                        &forgotten,
                        None,
                        false,
                        true,
                        event,
                    )?;
                    *found = Some((Instant::now(), forgotten.clone(), rows.clone()));
                    rows
                }
            };
            drop(found);
            let used_dirs: BTreeSet<_> = recent.iter().map(|folder| folder.directory()).collect();
            let used_keys = projects::rows::recent_project_keys(&recent, &node);
            let taken = |row: &Value| {
                row["key"] != "" && (used_dirs.contains(Path::new(row["directory"].as_str().unwrap_or_default()))
                    || used_keys.contains(row["key"].as_str().unwrap_or_default()))
            };
            let mut rows: Vec<Value> = rows.into_iter().filter(|row| !taken(row)).collect();
            rows.sort_by(|a, b| {
                (a["name"].as_str(), a["directory"].as_str())
                    .cmp(&(b["name"].as_str(), b["directory"].as_str()))
            });
            Ok(Value::Array(rows))
        },
    );
}

fn cached_discovery(user: &Path, home: &Path) -> Arc<[projects::rows::Recent]> {
    let mut cache = DISCOVERED.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((_, rows)) = cache.as_ref().filter(|(at, _)| at.elapsed() < DISCOVERY_TTL) {
        return Arc::clone(rows);
    }
    let mut folders = discover(user, home);
    folders.sort_unstable_by(|a, b| a.directory().cmp(b.directory()));
    for folder in &mut folders {
        folder.read_discovery_origin();
    }
    let rows: Arc<[_]> = folders.into();
    *cache = Some((Instant::now(), Arc::clone(&rows)));
    rows
}

fn found_summaries(
    user: &Path,
    home: &Path,
    recent: &[projects::rows::Recent],
    forgotten: &BTreeSet<PathBuf>,
) -> Vec<Value> {
    let discovered = cached_discovery(user, home);
    let mut used = BTreeSet::new();
    let mut plain = BTreeMap::new();
    let mut keys = BTreeSet::new();
    for folder in recent {
        let path = folder.directory();
        if !path.is_absolute() || forgotten.contains(path) || projects::protected::background_read_blocked(path) {
            continue;
        }
        let (git, pack) = projects::checkout::definition(path);
        if let Some(root) = git.or(pack) {
            used.extend([path, root, folder.worktree_of()]);
            keys.insert(folder.recorded_key());
        } else if folder.recorded_key().is_empty() && presence::folder_id(path).is_ok_and(|id| id == folder.folder_id()) {
            plain.entry(path).or_insert(folder);
        }
    }
    let mut rows: Vec<_> = discovered.iter().filter_map(|folder| {
        let path = folder.directory();
        plain.remove(path);
        let key = folder.recorded_key();
        (!used.contains(path) && !forgotten.contains(path) && (key.is_empty() || keys.insert(key)))
            .then(|| folder.discovered_summary())
    }).collect();
    rows.extend(plain.into_values().map(projects::rows::Recent::discovered_summary));
    rows.sort_by(|a, b| {
        (a["name"].as_str(), a["directory"].as_str())
            .cmp(&(b["name"].as_str(), b["directory"].as_str()))
    });
    rows
}

// Go's GitHub checkout preview selects a matching local checkout or a free clone destination.
pub(in crate::gateway) fn github_checkout(g: &mut Gateway, request: Request, call: &Call) {
    let owner = call.arg("owner").unwrap_or_default();
    let name = call.arg("name").unwrap_or_default();
    if !github::valid_repo(owner, name) {
        return call.finish(request, Err(github::INVALID_REPO));
    }
    let origin = format!("github.com/{owner}/{name}").to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    read_off_handler(
        g,
        request,
        call,
        CHECKOUT_TIMEOUT,
        &FOLDER_READS,
        4,
        move |db, home, _| {
            let (path, reuse) = resolve_checkout(db, home, &origin, &name)?;
            Ok(serde_json::json!({"path":path,"reuse":reuse}))
        },
    );
}

pub(in crate::gateway) fn resolve_checkout(
    db: &mut Handle,
    home: &Path,
    origin: &str,
    name: &str,
) -> Result<(PathBuf, bool), Failure> {
    use projects::checkout;
    let origin = checkout::canonical_origin(home, origin.to_owned());
    let roots = worktrees::trusted_workspaces(db, home);
    let projects = Path::new(&roots[0]).join("projects");
    let node = mesh::node_id(db)?;
    let deadline = Instant::now() + CHECKOUT_TIMEOUT;
    let mut seen = BTreeSet::new();
    let mut matches = |directory: &Path| {
        if Instant::now() >= deadline || projects::protected::background_read_blocked(directory) {
            return None;
        }
        let top = checkout::definition(directory).0?;
        if !seen.insert(top.to_owned())
            || roots
                .iter()
                .any(|root| worktrees::git::inside_worktrees(root, &top.to_string_lossy()))
        {
            return None;
        }
        let wait = deadline.checked_duration_since(Instant::now())?;
        let raw = worktrees::git::run(top, wait, &["config", "--get", "remote.origin.url"]).ok()?;
        (!origin.is_empty() && checkout::origin_key(home, &raw).as_deref() == Some(origin.as_str())).then(|| top.to_owned())
    };
    for row in recent_launches(db, &node, None)? {
        if let Some(top) = matches(row.directory()) {
            return Ok((top, true));
        }
    }
    let cached = FOUND.try_lock().ok().and_then(|found| {
        let (at, _, rows) = found.as_ref()?;
        (at.elapsed() < DISCOVERY_TTL).then(|| {
            rows.iter()
                .flat_map(|row| row["checkouts"].as_array().into_iter().flatten())
                .filter_map(|row| row["directory"].as_str().map(PathBuf::from))
                .collect::<Vec<_>>()
        })
    });
    if let Some(checkouts) = cached {
        if let Some(top) = checkouts.iter().find_map(|dir| matches(dir)) {
            return Ok((top, true));
        }
    } else if let Some(user) = std::env::home_dir() {
        for row in discover(&user, home) {
            if let Some(top) = matches(row.directory()) {
                return Ok((top, true));
            }
        }
    }
    if Instant::now() >= deadline {
        return Err((504, "Folder read timed out."));
    }
    if let Ok(entries) = std::fs::read_dir(&projects) {
        let mut dirs: Vec<_> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        dirs.sort_unstable();
        if let Some(top) = dirs.iter().find_map(|dir| matches(dir)) {
            return Ok((top, true));
        }
    }
    let stem = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let stem = if stem.is_empty() {
        format!("session-{}", start::random_hex(3)?)
    } else {
        stem[..stem.len().min(40)].trim_end_matches('-').to_owned()
    };
    let mut path = projects.join(&stem);
    for n in 2..50 {
        if path.symlink_metadata().is_err() {
            break;
        }
        path = projects.join(format!("{stem}-{n}"));
    }
    Ok((path, false))
}

// discoverFolders: Git checkouts and agentpack projects up to three levels below likely roots.
fn discover(user: &Path, home: &Path) -> Vec<projects::rows::Recent> {
    const BUDGET: usize = 5000;
    let mut found = Vec::new();
    let mut visited = std::collections::HashMap::<std::path::PathBuf, i32>::new();
    let workspace = home.to_string_lossy().into_owned();
    fn scan(
        dir: &Path,
        remaining: i32,
        workspace: &str,
        visited: &mut std::collections::HashMap<std::path::PathBuf, i32>,
        found: &mut Vec<projects::rows::Recent>,
    ) {
        if visited.len() >= BUDGET
            || worktrees::git::inside_worktrees(workspace, &dir.to_string_lossy())
            || paths::requires_user_access(dir)
        {
            return;
        }
        let seen = visited.get(dir).copied();
        if seen.is_some_and(|prev| prev >= remaining) {
            return;
        }
        visited.insert(dir.to_owned(), remaining);
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return;
        }
        let repo = marker(dir, ".git");
        if (repo || marker(dir, "agentpack.toml")) && seen.is_none() {
            if let Ok(id) = presence::folder_id(dir) {
                found.push(projects::rows::Recent::folder(dir.to_owned(), id));
            }
        }
        if repo || remaining == 0 {
            return;
        }
        let Ok(children) = std::fs::read_dir(dir) else {
            return;
        };
        for child in children.flatten() {
            if visited.len() >= BUDGET {
                break;
            }
            let name = child.file_name().to_string_lossy().into_owned();
            if !child.file_type().is_ok_and(|t| t.is_dir())
                || name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "node_modules" | "vendor" | "Library" | "AppData"
                )
            {
                continue;
            }
            scan(&dir.join(&name), remaining - 1, workspace, visited, found);
        }
    }
    if paths::requires_user_access(user) {
        return found;
    }
    if !marker(user, ".git") {
        for root in [
            "projects",
            "src",
            "code",
            "dev",
            "work",
            "repos",
            "git",
            "Developer",
        ] {
            let (root, from) = (user.join(root), found.len());
            scan(&root, 3, &workspace, &mut visited, &mut found);
            if paths::requires_user_access(&root) || marker(&root, ".git") {
                continue;
            }
            // A plain folder kept among the projects is one too, unless it only holds others.
            for child in std::fs::read_dir(&root).into_iter().flatten().flatten() {
                let path = child.path();
                if child.file_type().is_ok_and(|t| t.is_dir())
                    && !child.file_name().to_string_lossy().starts_with('.')
                    && !paths::requires_user_access(&path)
                    && !found[from..].iter().any(|known| known.directory().starts_with(&path))
                {
                    if let Ok(id) = presence::folder_id(&path) {
                        found.push(projects::rows::Recent::plain(path, id));
                    }
                }
            }
        }
        let go = user.join("go");
        if !paths::requires_user_access(&go)
            && go.symlink_metadata().is_ok_and(|m| m.is_dir())
            && !marker(&go, ".git")
        {
            scan(&go.join("src"), 3, &workspace, &mut visited, &mut found);
        }
    }
    scan(user, 3, &workspace, &mut visited, &mut found);
    found
}

#[test]
fn a_plain_folder_among_the_projects_is_found_unless_it_only_holds_others() {
    let user = tempfile::tempdir().unwrap();
    for path in ["projects/repo/.git", "projects/notes/drafts", "projects/group/inner/.git", "projects/.cache", "other/plain"] {
        std::fs::create_dir_all(user.path().join(path)).unwrap();
    }
    let found = discover(user.path(), &user.path().join("home"));
    let mut names: Vec<_> = found.iter().map(|row| row.directory().strip_prefix(user.path()).unwrap().to_owned()).collect();
    names.sort_unstable();
    assert_eq!(names, ["projects/group/inner", "projects/notes", "projects/repo"].map(PathBuf::from));
}

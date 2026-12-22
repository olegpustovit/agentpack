// Chat worktrees: the workspace folder, clean-up settings, listing and removal.
use super::*;
pub(super) mod files;
pub(super) mod git;
pub(super) mod clean;
pub(super) mod restore;
pub(super) mod session;
use serde::Deserialize;
use sessions::paths;
use std::collections::HashMap;
use std::path::Path;

const WORKSPACE_FOLDER: &str = "workspace_folder";
const WORKSPACE_ROOTS: &str = "workspace_roots";
const CLEAN_AFTER: &str = "worktree_clean_after";
const DEFAULT_CLEAN_AFTER: &str = "7d";

fn clean_after_valid(value: &str) -> bool {
    matches!(value, "1d" | "3d" | "7d" | "" | "30d" | "never")
}

fn setting(db: &mut Handle, key: &str) -> Result<String, Failure> {
    let mut value = String::new();
    bound_rows(db, DB_PREPARE, b"SELECT value FROM node_settings WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND key=?", &[&text_param(key)], 1, |row| {
        value = db_string(row)?;
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    Ok(value)
}

fn set_setting(db: &mut Handle, key: &str, value: &str) -> Result<(), Failure> {
    exec(db, &[b"INSERT INTO node_settings(node_id,key,value) VALUES ((SELECT node_id FROM local_node WHERE id=1),?,?) ON CONFLICT(node_id,key) DO UPDATE SET value=excluded.value", &text_param(key), &text_param(value)])
}

// The folder whose worktrees/ holds new chat worktrees; the gateway home by default.
pub(super) fn workspace_folder(db: &mut Handle, home: &Path) -> String {
    match setting(db, WORKSPACE_FOLDER) {
        Ok(value) if !value.is_empty() => paths::clean(&value),
        _ => home.to_string_lossy().into_owned(),
    }
}

// Every workspace folder this node has used, current first.
pub(super) fn trusted_workspaces(db: &mut Handle, home: &Path) -> Vec<String> {
    let mut roots = vec![workspace_folder(db, home)];
    let listed: Vec<String> = setting(db, WORKSPACE_ROOTS)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    for root in listed {
        let root = paths::clean(&root);
        if !root.is_empty() && !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

fn remember_workspace(db: &mut Handle, home: &Path, folder: &str) -> Result<(), Failure> {
    let mut next = vec![paths::clean(folder)];
    for root in trusted_workspaces(db, home) {
        if !next.contains(&root) {
            next.push(root);
        }
    }
    set_setting(
        db,
        WORKSPACE_ROOTS,
        &serde_json::to_string(&next).map_err(|_| UNAVAILABLE)?,
    )?;
    set_setting(db, WORKSPACE_FOLDER, &next[0])
}

fn settings_reply(db: &mut Handle, home: &Path) -> Result<Reply, Failure> {
    let value = setting(db, CLEAN_AFTER).unwrap_or_default();
    let clean = if value.is_empty() || !clean_after_valid(&value) {
        DEFAULT_CLEAN_AFTER.to_owned()
    } else {
        value
    };
    // Go writes a map, so keys are sorted.
    let body = serde_json::to_string(
        &serde_json::json!({ "clean_after": clean, "folder": workspace_folder(db, home) }),
    )
    .map_err(|_| UNAVAILABLE)?;
    Ok(json_response(saved_sessions::escape_json(&body) + "\n"))
}

// gitFailure: a JSON error body.
fn git_failure(g: &Gateway, status: u16, message: &str) -> Reply {
    if status >= 500 {
        g.logs.hook.fail_msg(message);
    }
    json_error(status, message)
}

// GET and PUT /api/worktrees/settings
pub(super) fn settings(g: &mut Gateway, request: &mut Request, _: &Call) -> Result<Reply, Failure> {
    let home = g.archive.home.to_owned();
    if request.method() != &Method::Put {
        return settings_reply(g.db, &home);
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        folder: Option<String>,
        clean_after: Option<String>,
    }
    let input: Option<Input> = read_input(request)?;
    let (folder, clean_after) = input.map_or((None, None), |i| (i.folder, i.clean_after));
    if let Some(folder) = folder {
        let folder = paths::clean(folder.trim());
        if !Path::new(&folder).is_absolute() {
            return Err((400, "folder must be absolute"));
        }
        let root = Path::new(&folder).join("worktrees");
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        if let Err(e) = builder.create(&root) {
            // Like os.MkdirAll, name the component that is not a folder.
            let blocked = root.ancestors().find(|p| {
                p.symlink_metadata()
                    .is_ok_and(|m| !m.is_dir() && !p.is_dir())
            });
            return Ok(git_failure(
                g,
                400,
                &go_path_error("mkdir", blocked.unwrap_or(&root), &e),
            ));
        }
        if remember_workspace(g.db, &home, &folder).is_err() {
            return Ok(git_failure(g, 500, "could not save the workspace folder"));
        }
    }
    if let Some(clean_after) = clean_after {
        if !clean_after_valid(&clean_after) {
            return Err((400, "clean_after must be 1d, 3d, 7d, 30d or never"));
        }
        if set_setting(g.db, CLEAN_AFTER, &clean_after).is_err() {
            return Ok(git_failure(g, 500, "could not save the clean-up setting"));
        }
    }
    settings_reply(g.db, &home)
}

// The text of Go's *fs.PathError for the common causes.
pub(super) fn go_path_error(op: &str, path: &Path, error: &std::io::Error) -> String {
    let cause = match error.kind() {
        std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        std::io::ErrorKind::NotFound => "no such file or directory".to_owned(),
        std::io::ErrorKind::NotADirectory => "not a directory".to_owned(),
        std::io::ErrorKind::AlreadyExists => "file exists".to_owned(),
        std::io::ErrorKind::ReadOnlyFilesystem => "read-only file system".to_owned(),
        _ => error.to_string(),
    };
    format!("{op} {}: {cause}", path.display())
}

#[derive(Default, serde::Serialize)]
struct Row {
    #[serde(flatten)]
    status: git::Status,
    path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    main: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    base: String,
    unpushed: i64,
    merged: bool,
    orphaned: bool,
    sessions: Vec<String>,
    running: i64,
    size: i64,
    idle: bool,
    parked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

struct Listed {
    id: String,
    directory: String,
    worktree_of: String,
    last_used: i64,
    transport: String,
    conversation: String,
    ended: bool,
    closed: bool,
}

fn local_sessions(db: &mut Handle) -> Result<Vec<Listed>, Failure> {
    let sql = format!("SELECT {} FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND hidden=0 AND directory<>''", saved_sessions::COLUMNS);
    let mut rows = Vec::new();
    saved_sessions::query_rows(db, &sql, &[], "", |row, last_used| {
        rows.push(Listed {
            id: row.id,
            directory: row.directory,
            worktree_of: row.worktree_of,
            last_used,
            transport: row.transport,
            conversation: row.conversation_state,
            ended: row.ended_at.is_some(),
            closed: row.closed_at.is_some(),
        })
    })?;
    Ok(rows)
}

fn idle_after(db: &mut Handle) -> Option<std::time::Duration> {
    let day = 24 * 60 * 60;
    let days = match setting(db, CLEAN_AFTER).unwrap_or_default().as_str() {
        "1d" => 1,
        "3d" => 3,
        "30d" => 30,
        "never" => return None,
        _ => 7,
    };
    Some(std::time::Duration::from_secs(days * day))
}

// worktreeLastUsed: the newest launch inside root, else the folder's modification time.
fn last_used(root: &str, sessions: &[Listed]) -> Option<i64> {
    sessions
        .iter()
        .filter(|s| git::within(root, &s.directory))
        .map(|s| s.last_used)
        .max()
        .filter(|t| *t > 0)
        .or_else(|| {
            let modified = std::fs::metadata(root).and_then(|m| m.modified()).ok()?;
            modified
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_nanos() as i64)
        })
}

// GET /api/worktrees lists every worktree agentpack made on this machine, with what is in it.
pub(super) fn list(g: &mut Gateway, request: Request, call: &Call) {
    let home = g.archive.home.to_owned();
    let directory = call.arg("directory").unwrap_or_default().to_owned();
    let prepared = (|| {
        if !git::available() {
            return Ok(None);
        }
        let (all, idle, roots) = transaction(g.db, false, |db| {
            Ok((
                local_sessions(db)?,
                idle_after(db),
                trusted_workspaces(db, &home),
            ))
        })?;
        if !directory.is_empty() {
            if !Path::new(&directory).is_absolute() {
                return Err((400, "folder path must be absolute"));
            }
            if !sessions::startable_directory(g, call, &directory) {
                return Err((400, "choose a project folder from this node"));
            }
        }
        Ok(Some((all, idle, roots)))
    })();
    let (all, idle, roots) = match prepared {
        Ok(Some(prepared)) => prepared,
        Ok(None) => {
            return call.finish(
                request,
                Ok(json_response("{\"git\":false,\"worktrees\":[]}\n".into())),
            )
        }
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let route = call.route;
    let spawned = std::thread::Builder::new()
        .name("worktrees".into())
        .spawn(move || {
            let rows = list_rows(&roots, &directory, &all, idle);
            #[derive(serde::Serialize)]
            struct List {
                git: bool,
                worktrees: Vec<Row>,
            }
            let body = serde_json::to_string(&List {
                git: true,
                worktrees: rows,
            })
            .unwrap_or_default();
            let reply = json_response(saved_sessions::escape_json(&body) + "\n");
            let _ = request.respond(secure_headers(reply, route.etag()));
        });
    if spawned.is_err() {
        eprintln!("ap-host: could not list worktrees");
    }
}

fn workspace_for<'a>(roots: &'a [String], dir: &str) -> Option<&'a str> {
    roots
        .iter()
        .find(|folder| git::inside_worktrees(folder, dir))
        .map(String::as_str)
}

fn list_rows(
    roots: &[String],
    directory: &str,
    all: &[Listed],
    idle: Option<std::time::Duration>,
) -> Vec<Row> {
    let mut directories = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if !directory.is_empty() {
        for entry in git::list(Path::new(directory)).unwrap_or_default() {
            if workspace_for(roots, &entry.path).is_some() && seen.insert(entry.path.clone()) {
                directories.push(entry.path);
            }
        }
    } else {
        for folder in roots {
            let root = git::worktrees_root(folder);
            if paths::requires_user_access(Path::new(&root)) {
                continue;
            }
            for project in sorted_dir(&root) {
                let parent = Path::new(&root).join(&project);
                if !parent.is_dir() || paths::requires_user_access(&parent) {
                    continue;
                }
                for entry in sorted_dir(&parent.to_string_lossy()) {
                    let path = parent.join(entry).to_string_lossy().into_owned();
                    if Path::new(&path).is_dir()
                        && !git_metadata_requires_user_access(&path)
                        && seen.insert(path.clone())
                    {
                        directories.push(path);
                    }
                }
            }
        }
    }
    let open: Vec<&Listed> = all.iter().filter(|s| !s.closed).collect();
    // Up to eight worktrees are read at once, as Go's errgroup limit does.
    let open = &open;
    let mut rows: Vec<Row> = std::thread::scope(|scope| {
        directories
            .chunks(8)
            .flat_map(|chunk| {
                let reads: Vec<_> = chunk
                    .iter()
                    .map(|path| scope.spawn(move || row(roots, path, open, all, idle)))
                    .collect();
                reads
                    .into_iter()
                    .map(|read| read.join().unwrap_or_default())
                    .collect::<Vec<_>>()
            })
            .collect()
    });
    if directory.is_empty() {
        rows.extend(parked_rows(roots, all, &mut seen));
    }
    rows
}

// os.ReadDir order: sorted by name.
fn sorted_dir(path: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

// paths.GitMetadataRequiresUserAccess for a worktree's .git pointer.
fn git_metadata_requires_user_access(dir: &str) -> bool {
    paths::requires_user_access(Path::new(dir))
        || paths::requires_user_access(&Path::new(dir).join(".git"))
}

fn row(
    roots: &[String],
    path: &str,
    open: &[&Listed],
    all: &[Listed],
    idle: Option<std::time::Duration>,
) -> Row {
    let mut row = Row {
        path: path.to_owned(),
        size: git::dir_size(path),
        ..Row::default()
    };
    for session in open.iter().filter(|s| git::within(path, &s.directory)) {
        row.sessions.push(session.id.clone());
        if !session.ended {
            row.running += 1;
        }
    }
    if let Some(used) = last_used(path, all) {
        row.last_used = saved_sessions::timestamp(used);
        let age = sessions::now_nanos().saturating_sub(used).max(0) as u128;
        row.idle = idle.is_some_and(|idle| row.running == 0 && age >= idle.as_nanos());
    }
    let Some(folder) = workspace_for(roots, path) else {
        row.orphaned = true;
        return row;
    };
    let Ok(git::LinkedWorktree { main, main_head, .. }) = git::worktree_main(folder, path) else {
        row.orphaned = true;
        return row;
    };
    row.main = main.clone();
    match git::status(Path::new(path)) {
        Ok(status) => row.status = status,
        Err(e) => {
            row.error = e;
            return row;
        }
    }
    row.base =
        git::line(Path::new(&main), &["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
    if !main_head.is_empty() && !row.status.head.is_empty() {
        (row.merged, row.unpushed) = if row.status.upstream.is_empty() {
            git::ahead_behind(Path::new(path), &main_head, &row.status.head)
                .map_or((false, 0), |(ahead, _)| (ahead == 0, ahead))
        } else {
            (
                git::merged(Path::new(path), &main_head, &row.status.head),
                row.status.ahead,
            )
        };
        row.merged = row.merged || session::pull_request_merged(path, &row.status);
    }
    row
}

const PARK_PREFIX: &str = "refs/agentpack/park/";

fn parked_rows(
    roots: &[String],
    all: &[Listed],
    skip: &mut std::collections::HashSet<String>,
) -> Vec<Row> {
    let mains: std::collections::BTreeSet<&str> = all
        .iter()
        .filter(|s| !s.worktree_of.is_empty())
        .map(|s| s.worktree_of.as_str())
        .collect();
    let mut rows = Vec::new();
    for main in mains {
        let Ok(top) = git::line(Path::new(main), &["rev-parse", "--show-toplevel"]) else {
            continue;
        };
        let Ok(out) = git::run(
            Path::new(&top),
            git::TIMEOUT,
            &["for-each-ref", "--format=%(refname)", PARK_PREFIX],
        ) else {
            continue;
        };
        let hash = git::project_hash(&top);
        for reference in out.trim().lines().filter(|l| !l.is_empty()) {
            let slug = reference.trim_start_matches(PARK_PREFIX);
            for folder in roots {
                let path = Path::new(&git::worktrees_root(folder))
                    .join(&hash)
                    .join(slug)
                    .to_string_lossy()
                    .into_owned();
                if !skip.insert(path.clone()) {
                    continue;
                }
                let mut row = parked(main, reference, &path);
                row.last_used = last_used(&path, all).and_then(saved_sessions::timestamp);
                row.sessions.extend(
                    all.iter()
                        .filter(|s| git::within(&path, &s.directory))
                        .map(|s| s.id.clone()),
                );
                rows.push(row);
                break;
            }
        }
    }
    rows
}

// readParkedWorktree
fn parked(main: &str, reference: &str, path: &str) -> Row {
    let dir = Path::new(main);
    let mut row = Row {
        path: path.to_owned(),
        main: main.to_owned(),
        parked: true,
        ..Row::default()
    };
    let slug = reference.trim_start_matches(PARK_PREFIX);
    row.status.branch = git::line(dir, &["log", "-1", "--pretty=%s", reference])
        .ok()
        .and_then(|m| {
            m.strip_prefix("agentpack ")
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| format!("ap/{slug}"));
    let Ok(snap) = git::line(dir, &["rev-parse", reference]) else {
        return row;
    };
    row.status.head.clone_from(&snap);
    if let Ok(parent) = git::line(dir, &["rev-parse", &format!("{snap}^")]) {
        if let Ok(out) = git::run(
            dir,
            git::TIMEOUT,
            &[
                "diff-tree",
                "--no-commit-id",
                "--name-status",
                "-r",
                &parent,
                &snap,
            ],
        ) {
            for line in out.trim().lines().filter(|l| !l.is_empty()) {
                if line.starts_with("A\t") {
                    row.status.untracked += 1;
                } else {
                    row.status.dirty += 1;
                }
            }
        }
    }
    if let Ok(main_head) = git::line(dir, &["rev-parse", "HEAD"]) {
        if let Some(branch_head) = git::line(
            dir,
            &[
                "rev-parse",
                "-q",
                "--verify",
                &format!("refs/heads/{}", row.status.branch),
            ],
        )
        .ok()
        .filter(|h| !h.is_empty())
        {
            row.status.head.clone_from(&branch_head);
            let ahead = git::ahead_behind(dir, &main_head, &branch_head).map_or(0, |(a, _)| a);
            row.unpushed = ahead;
            row.merged = ahead == 0 && git::merged(dir, &main_head, &branch_head);
        }
    }
    row.base = git::line(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
    row
}

fn removal_folder<'a>(roots: &'a [String], path: &str) -> Result<&'a str, Failure> {
    workspace_for(roots, path)
        .filter(|folder| {
            Path::new(path).is_absolute()
                && Path::new(path).parent().and_then(Path::parent)
                    == Some(Path::new(&git::worktrees_root(folder)))
        })
        .ok_or((400, "choose a worktree from this machine"))
}

pub(super) fn remove_outcome(g: &mut Gateway, _: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let path = paths::clean(call.arg("path").unwrap_or_default());
    let roots = transaction(g.db, false, |db| Ok(trusted_workspaces(db, g.archive.home)))?;
    removal_folder(&roots, &path)?;
    let removed = match std::fs::symlink_metadata(&path) {
        Ok(_) => false,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => return Err((503, "Worktree outcome unavailable")),
    };
    Ok(json_response(format!("{{\"removed\":{removed}}}\n")))
}

// POST /api/worktrees/remove
pub(super) fn remove(g: &mut Gateway, request: Request, call: &Call) {
    let mut request = request;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        path: String,
        #[serde(default)]
        discard: bool,
    }
    let home = g.archive.home.to_owned();
    let prepared = (|| {
        let input: Option<Input> = read_input(&mut request)?;
        let Input { path, discard } = input.unwrap_or(Input {
            path: String::new(),
            discard: false,
        });
        let path = paths::clean(&path);
        let (open, roots) = transaction(g.db, false, |db| {
            Ok((local_sessions(db)?, trusted_workspaces(db, &home)))
        })?;
        let folder = removal_folder(&roots, &path)?.to_owned();
        if open
            .iter()
            .any(|s| !s.closed && !s.ended && git::within(&path, &s.directory))
        {
            return Ok(Err(
                "Stop the sessions running in this worktree first.".to_owned()
            ));
        }
        Ok(Ok((folder, path, discard)))
    })();
    let (folder, path, discard) = match prepared {
        Ok(Ok(work)) => work,
        Ok(Err(message)) => return call.finish(request, Ok(git_failure(g, 409, &message))),
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let route = call.route;
    let gateway = g.mesh.sender.clone();
    let trace = Arc::clone(&g.logs.hook.current.borrow());
    let spawned = std::thread::Builder::new()
        .name("worktree-remove".into())
        .spawn(move || {
            let result = clean::stop_apps(&gateway, Path::new(&path))
                .map_err(|cause| {
                    trace.lock().unwrap().fail(&cause);
                    "Stop the app before removing its worktree".to_owned()
                })
                .and_then(|_| git::remove(&folder, &path, discard));
            let reply = match result {
                Ok(()) => json_response("{\"removed\":true}\n".into()),
                Err(message) => json_error(409, &message),
            };
            let _ = request.respond(secure_headers(reply, route.etag()));
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("could not remove a worktree");
    }
}

// removeClosedWorktree: a closed chat's clean, merged worktree goes once no other open chat uses it.
pub(super) fn remove_closed(
    db: &mut Handle,
    home: &Path,
    directory: &str,
    worktree_of: &str,
) -> Result<(), String> {
    let roots = trusted_workspaces(db, home);
    let Some(folder) = workspace_for(&roots, directory) else {
        return Ok(());
    };
    if paths::requires_user_access(Path::new(worktree_of))
        || git_metadata_requires_user_access(directory)
    {
        return Ok(());
    }
    let Ok(git::LinkedWorktree { main, root, .. }) = git::worktree_main(folder, directory) else {
        return Ok(());
    };
    let open = local_sessions(db).map_err(|(_, message)| message.to_owned())?;
    if open
        .iter()
        .any(|s| !s.closed && git::within(&root, &s.directory))
    {
        return Ok(());
    }
    let Ok(status) = git::status(Path::new(&root)) else {
        return Ok(());
    };
    if status.dirty + status.untracked > 0 {
        return Ok(());
    }
    let merged = git::line(Path::new(&main), &["rev-parse", "HEAD"])
        .is_ok_and(|head| git::merged(Path::new(&root), &head, "HEAD"))
        || session::pull_request_merged(&root, &status);
    if merged {
        git::run(
            Path::new(&main),
            git::TIMEOUT,
            &["worktree", "remove", &root],
        )?;
    }
    Ok(())
}

fn json_error(status: u16, message: &str) -> Reply {
    let body = serde_json::to_string(
        &serde_json::json!({ "error": crate::state::obs::redact_text(message) }),
    )
    .unwrap_or_default();
    json_response(saved_sessions::escape_json(&body) + "\n").with_status_code(status)
}

// POST /api/worktrees/push pushes the worktree's branch to origin.
pub(super) fn push(g: &mut Gateway, request: Request, call: &Call) {
    let mut request = request;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        path: String,
    }
    let home = g.archive.home.to_owned();
    let prepared = (|| {
        let input: Option<Input> = read_input(&mut request)?;
        let path = paths::clean(&input.map(|i| i.path).unwrap_or_default());
        let roots = transaction(g.db, false, |db| Ok(trusted_workspaces(db, &home)))?;
        workspace_for(&roots, &path)
            .filter(|folder| {
                Path::new(&path).is_absolute()
                    && Path::new(&path).parent().and_then(Path::parent)
                        == Some(Path::new(&git::worktrees_root(folder)))
            })
            .map(|folder| (folder.to_owned(), path.clone()))
            .ok_or((400, "choose a worktree from this machine"))
    })();
    let (folder, path) = match prepared {
        Ok(work) => work,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let route = call.route;
    let logs = g.logs.hook.logs();
    let spawned = std::thread::Builder::new()
        .name("worktree-push".into())
        .spawn(move || {
            let reply = (|| {
                git::worktree_main(&folder, &path).map_err(|e| json_error(400, &e))?;
                let branch = git::line(Path::new(&path), &["symbolic-ref", "--short", "HEAD"])
                    .map_err(|_| json_error(409, "The worktree is not on a branch."))?;
                git::run(
                    Path::new(&path),
                    std::time::Duration::from_secs(120),
                    &["push", "-u", "origin", &branch],
                )
                .map_err(|e| {
                    let mut event = crate::state::obs::Event::new(
                        &logs.node,
                        "gateway",
                        "background",
                        "worktree_push",
                        "",
                    );
                    event.fail(&e);
                    logs.record(event);
                    json_error(502, &e)
                })?;
                Ok::<_, Reply>(json_response("{\"pushed\":true}\n".into()))
            })()
            .unwrap_or_else(|reply| reply);
            let _ = request.respond(secure_headers(reply, route.etag()));
        });
    if spawned.is_err() {
        eprintln!("ap-host: could not push a worktree");
    }
}

// definitionRootFor: a fresh worktree shares the definition root of its main folder's launch.
// shortcut: a project pack bound to the worktree itself (network.ProjectDefinition) is not read here.
pub(super) fn definition_root_for(db: &mut Handle, main: &str) -> String {
    let mut found = None;
    let sql = format!("SELECT definition_root,folder_id FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND hidden=0 AND transport<>'shell' AND directory=? ORDER BY last_used DESC,id DESC LIMIT 1");
    let _ = bound_rows(
        db,
        DB_PREPARE,
        sql.as_bytes(),
        &[&text_param(main)],
        2,
        |row| {
            found = Some((db_string(row)?, db_string(row)?));
            Ok(())
        },
    );
    match found {
        Some((root, folder))
            if !root.is_empty()
                && presence::folder_id(Path::new(main)).is_ok_and(|id| id == folder) =>
        {
            root
        }
        _ => main.to_owned(),
    }
}

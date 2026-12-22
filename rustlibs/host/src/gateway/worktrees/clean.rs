use super::*;
use super::super::replication::moves::Moves;
use crate::state::obs;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const NAME: &str = "gateway.worktrees";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_UNTRACKED: u64 = 100 << 20;
const MOVE_REFS: &[&str] = &["refs/agentpack/moves/", "refs/agentpack/incoming/"];
static CLEAN: Mutex<()> = Mutex::new(());

#[derive(Default, serde::Serialize)]
struct ResultCounts {
    parked: usize,
    removed: usize,
    freed: i64,
}

pub(in crate::gateway) fn serve(g: &mut Gateway, request: Request, call: &Call) {
    if !account(g.db, call).is_ok_and(|account| account.owner) {
        return call.finish(request, Err((403, "owner account required")));
    }
    let receipt = match mutation_receipts::Receipt::for_account(g, &request, call, "clean").and_then(|receipt| {
        if let Some(receipt) = &receipt { receipt.begin(g.db)?; }
        Ok(receipt)
    }) {
        Ok(receipt) => receipt,
        Err(error) => return call.finish(request, Err(error)),
    };
    let home = g.archive.home.to_owned();
    let gateway = g.mesh.sender.clone();
    let logs = g.logs.hook.logs();
    let moves = g.replication.moves.clone();
    if std::thread::Builder::new()
        .name(NAME.into())
        .spawn(move || {
            let reply = pass(&home, &gateway, &logs, &moves, true)
                .and_then(|counts| {
                    if let Some(receipt) = &receipt {
                        receipt.complete(&mut sessions::connection()?).map_err(|(_, message)| message)?;
                    }
                    Ok(counts)
                })
                .map(|counts| json_response(serde_json::to_string(&counts).unwrap() + "\n"))
                .unwrap_or_else(|_| json_error(500, "gateway operation failed"));
            http::respond(request, reply);
        })
        .is_err()
    {
        g.logs.hook.fail_msg("start worktree clean-up");
    }
}

pub(in crate::gateway) fn spawn(
    home: PathBuf,
    gateway: mesh::Sender,
    logs: Arc<obs::runtime::Runtime>,
    stop: Arc<AtomicBool>,
    moves: Moves,
) {
    let runtime = logs.clone();
    if std::thread::Builder::new()
        .name(NAME.into())
        .spawn(move || {
            let interval = Duration::from_secs(60 * 60);
            while !stop.load(Ordering::Acquire) && gateway.alive() {
                let start = Instant::now();
                let _ = pass(&home, &gateway, &logs, &moves, false);
                while start.elapsed() < interval && !stop.load(Ordering::Acquire) && gateway.alive()
                {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        })
        .is_err()
    {
        let mut event = obs::Event::new(&runtime.node, "gateway", "background", NAME, "");
        event.fail("start hourly worktree clean-up");
        runtime.record(event);
    }
}

pub(in crate::gateway) fn park_source(g: &mut Gateway, source: PathBuf) {
    let home = g.archive.home.to_owned();
    let gateway = g.mesh.sender.clone();
    let logs = g.logs.hook.logs();
    if std::thread::Builder::new()
        .name("worktree-park".into())
        .spawn(move || {
            let _guard = CLEAN.lock().unwrap();
            let operation = || -> Result<(), String> {
                let mut db = sessions::connection()?;
                let roots = trusted_workspaces(&mut db, &home);
                let Some(directory) = source.to_str() else {
                    return Ok(());
                };
                let Some(workspace) = workspace_for(&roots, directory) else {
                    return Ok(());
                };
                let Ok(tree) = git::worktree_main(workspace, directory) else {
                    return Ok(());
                };
                let all = local_sessions(&mut db).map_err(|(_, message)| message)?;
                park(&home, &gateway, &local_at(&all, &tree.root), &tree)?;
                Ok(())
            };
            if let Err(message) = operation() {
                let mut event =
                    obs::Event::new(&logs.node, "gateway", "background", "worktree_park", "");
                event.fail(&message);
                logs.record(event);
            }
        })
        .is_err()
    {
        g.logs.hook.fail_msg("start moved worktree parking");
    }
}

fn pass(
    home: &Path,
    gateway: &mesh::Sender,
    logs: &obs::runtime::Runtime,
    moves: &Moves,
    force: bool,
) -> Result<ResultCounts, String> {
    let _guard = CLEAN.lock().unwrap();
    let mut event = obs::Event::new(&logs.node, "gateway", "background", NAME, "");
    let result = clean(home, gateway, moves, force, &mut event);
    match &result {
        Ok(result) => {
            event.attrs["parked"] = result.parked.into();
            event.attrs["removed"] = result.removed.into();
        }
        Err(reason) => event.fail(reason),
    }
    logs.record(event);
    result
}

fn clean(
    home: &Path,
    gateway: &mesh::Sender,
    moves: &Moves,
    force: bool,
    event: &mut obs::Event,
) -> Result<ResultCounts, String> {
    let mut result = ResultCounts::default();
    if !git::available() {
        return Ok(result);
    }
    let mut db = sessions::connection()?;
    let keep = if force {
        Duration::ZERO
    } else if let Some(keep) = idle_after(&mut db) {
        keep
    } else {
        return Ok(result);
    };
    let roots = trusted_workspaces(&mut db, home);
    let sessions = local_sessions(&mut db).map_err(|(_, message)| message)?;
    let now = SystemTime::now();
    let mut repos = std::collections::BTreeSet::new();
    for folder in roots {
        for project in directories(Path::new(&folder).join("worktrees")) {
            for path in directories(&project) {
                if let Err(message) =
                    clean_one(&mut db, home, gateway, &folder, &path, keep, &mut result)
                {
                    event.fail(&message);
                }
            }
            let _ = fs::remove_dir(project);
        }
        for dir in directories(Path::new(&folder).join("projects")) {
            let path = dir.to_string_lossy();
            if sessions.iter().any(|session| {
                git::within(&path, &session.directory) || git::within(&path, &session.worktree_of)
            }) || !old(&dir, now, keep * 2)
                || !can_remove_clone(&dir)
            {
                repos.insert(dir);
                continue;
            }
            let size = git::dir_size(&path);
            if let Err(cause) = stop_apps(gateway, &dir)
                .and_then(|_| fs::remove_dir_all(&dir).map_err(|e| e.to_string()))
            {
                event.fail(&cause);
            } else {
                result.removed += 1;
                result.freed += size;
            }
        }
        let moves = Path::new(&folder).join("moves");
        if moves.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            for entry in fs::read_dir(moves).into_iter().flatten().flatten() {
                let path = entry.path();
                if !old(&path, now, DAY) {
                    continue;
                }
                let Ok(metadata) = path.symlink_metadata() else {
                    continue;
                };
                let (removed, size) = if metadata.is_dir() {
                    let size = git::dir_size(&path.to_string_lossy());
                    (fs::remove_dir_all(&path), size)
                } else {
                    (fs::remove_file(&path), metadata.len() as i64)
                };
                if let Err(error) = removed {
                    event.fail(&error.to_string());
                } else {
                    result.removed += 1;
                    result.freed += size;
                }
            }
        }
    }
    for session in &sessions {
        let path = if session.worktree_of.is_empty() {
            &session.directory
        } else {
            &session.worktree_of
        };
        if !git_metadata_requires_user_access(path) {
            if let Ok(repo) = git::line(Path::new(path), &["rev-parse", "--show-toplevel"]) {
                repos.insert(PathBuf::from(repo));
            }
        }
    }
    for dir in repos {
        clean_move_refs(&dir, now, moves, event);
    }
    Ok(result)
}

fn directories(path: impl AsRef<Path>) -> Vec<PathBuf> {
    let path = path.as_ref();
    if paths::requires_user_access(path) || !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let mut entries: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|ty| ty.is_dir()))
        .map(|entry| entry.path())
        .collect();
    entries.sort_unstable();
    entries
}

fn old(path: &Path, now: SystemTime, age: Duration) -> bool {
    path.symlink_metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| now.duration_since(at).ok())
        .is_some_and(|elapsed| elapsed >= age)
}

fn local_at<'a>(all: &'a [Listed], path: &str) -> Vec<&'a Listed> {
    let real = fs::canonicalize(path).ok();
    all.iter()
        .filter(|s| {
            git::within(path, &s.directory)
                || real.as_ref().is_some_and(|r| {
                    !paths::requires_user_access(Path::new(&s.directory))
                        && fs::canonicalize(&s.directory).is_ok_and(|d| d.starts_with(r))
                })
        })
        .collect()
}

fn blocked(sessions: &[&Listed], main: &Path) -> bool {
    sessions.iter().any(|s| {
        (!s.ended
            && (s.transport != "acp" || matches!(s.conversation.as_str(), "working" | "starting")))
            || git::line(
                main,
                &[
                    "rev-parse",
                    "-q",
                    "--verify",
                    &format!("{}{}", MOVE_REFS[0], s.id),
                ],
            )
            .is_ok()
    })
}

pub(super) fn stop_apps(gateway: &mesh::Sender, path: &Path) -> Result<(), String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let path = projects::checkout::canonical(path).unwrap_or_else(|_| path.to_owned());
    gateway.post(Box::new(move |g, _| {
        let _ = tx.send(projects::apps::stop_in(g, &path));
    }));
    rx.recv_timeout(Duration::from_secs(30))
        .map_err(|_| "stop project apps timed out")?
        .map_err(|(_, message)| message.to_owned())
}

fn clean_one(
    db: &mut Handle,
    home: &Path,
    gateway: &mesh::Sender,
    folder: &str,
    path: &Path,
    keep: Duration,
    result: &mut ResultCounts,
) -> Result<(), String> {
    let dir = path.to_str().ok_or("invalid worktree path")?;
    if git_metadata_requires_user_access(dir) {
        return Ok(());
    }
    let all = local_sessions(db).map_err(|(_, message)| message)?;
    let used = last_used(dir, &all).unwrap_or_default();
    if !keep.is_zero()
        && used > 0
        && sessions::now_nanos().saturating_sub(used) < keep.as_nanos() as i64
    {
        return Ok(());
    }
    let local = local_at(&all, dir);
    if blocked(&local, path) {
        return Ok(());
    }
    let tree = match git::worktree_main(folder, dir) {
        Ok(tree) => tree,
        Err(_) => {
            if local.iter().any(|s| !s.closed && s.transport == "acp") || !missing_gitdir(path) {
                return Ok(());
            }
            let size = git::dir_size(dir);
            fs::remove_dir_all(path).map_err(|e| e.to_string())?;
            result.removed += 1;
            result.freed += size;
            return Ok(());
        }
    };
    let main = Path::new(&tree.main);
    let status = git::status(path)?;
    let merged = !status.head.is_empty()
        && !tree.main_head.is_empty()
        && (git::merged(path, &tree.main_head, &status.head)
            || session::pull_request_merged(dir, &status));
    let clean = status.dirty == 0 && status.untracked == 0;
    let ahead = if status.upstream.is_empty() {
        git::ahead_behind(path, &tree.main_head, &status.head).map_or(0, |(ahead, _)| ahead)
    } else {
        status.ahead
    };
    if status.branch.is_empty() && !merged || clean && !merged && ahead == 0 {
        return Ok(());
    }
    let size = git::dir_size(dir);
    if clean && merged {
        stop_apps(gateway, path)?;
        git::run(
            main,
            git::TIMEOUT,
            &["worktree", "remove", "--", &tree.root],
        )?;
        if !status.branch.is_empty() {
            let _ = git::line(main, &["branch", "-d", "--", &status.branch]);
        }
        result.removed += 1;
    } else {
        if !park(home, gateway, &local, &tree)? {
            return Ok(());
        }
        result.parked += 1;
    }
    result.freed += size;
    Ok(())
}

// A dangling linked-worktree marker is the only case where cleanup removes a directory without git.
fn missing_gitdir(path: &Path) -> bool {
    let marker = path.join(".git");
    let Some(raw) = marker
        .symlink_metadata()
        .ok()
        .filter(|m| m.is_file() && m.len() <= 4096)
        .and_then(|_| fs::read_to_string(&marker).ok())
    else {
        return false;
    };
    let Some(target) = raw
        .strip_prefix("gitdir: ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let gitdir = path.join(target);
    !paths::requires_user_access(&gitdir)
        && gitdir
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn park(
    home: &Path,
    gateway: &mesh::Sender,
    sessions: &[&Listed],
    tree: &git::LinkedWorktree,
) -> Result<bool, String> {
    let root = Path::new(&tree.root);
    let main = Path::new(&tree.main);
    if blocked(sessions, main) || !fits_snapshot(root)? {
        return Ok(false);
    }
    for session in sessions {
        if !session.ended && session.transport == "acp" {
            super::sessions::stop_worker(home, &session.id, None)?;
        }
    }
    stop_apps(gateway, root)?;
    let status = git::status(root)?;
    if status.branch.is_empty() || status.head.is_empty() || !fits_snapshot(root)? {
        return Ok(false);
    }
    if status.dirty != 0 || status.untracked != 0 {
        let snap = snapshot(root, &status)?;
        let slug = root
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid worktree name")?;
        let reference = format!("{PARK_PREFIX}{slug}");
        git::line(root, &["cat-file", "-e", &format!("{snap}^{{commit}}")])?;
        git::line(root, &["update-ref", &reference, &snap])?;
        if git::line(root, &["rev-parse", "--verify", &reference])? != snap {
            return Err("park ref missing after write".into());
        }
    }
    git::run(
        main,
        git::TIMEOUT,
        &["worktree", "remove", "--force", "--", &tree.root],
    )?;
    Ok(true)
}

fn fits_snapshot(root: &Path) -> Result<bool, String> {
    let list = git::run(
        root,
        git::TIMEOUT,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let mut bytes = 0u64;
    for relative in list.split('\0').filter(|name| !name.is_empty()) {
        let file = root.join(relative);
        let metadata = file.symlink_metadata().map_err(|e| e.to_string())?;
        if metadata.is_file() {
            bytes = bytes.saturating_add(metadata.len());
            if bytes > MAX_UNTRACKED {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn snapshot(root: &Path, status: &git::Status) -> Result<String, String> {
    let temporary = tempfile::tempdir().map_err(|e| e.to_string())?;
    let index = temporary.path().join("index");
    let index = index.to_str().ok_or("invalid temporary index path")?;
    let env = [("GIT_INDEX_FILE", index)];
    git::run_env(root, git::TIMEOUT, &env, &["read-tree", &status.head])?;
    git::run_env(root, Duration::from_secs(120), &env, &["add", "-A"])?;
    let tree = git::run_env(root, git::TIMEOUT, &env, &["write-tree"])?;
    git::line(
        root,
        &[
            "-c",
            "user.name=Agentpack",
            "-c",
            "user.email=agentpack@localhost",
            "commit-tree",
            tree.trim(),
            "-p",
            &status.head,
            "-m",
            &format!("agentpack {}", status.branch),
        ],
    )
}

fn can_remove_clone(dir: &Path) -> bool {
    if !dir
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir())
        || git_metadata_requires_user_access(&dir.to_string_lossy())
    {
        return false;
    }
    git::list(dir).is_ok_and(|rows| rows.len() == 1)
        && git::line(
            dir,
            &[
                "for-each-ref",
                "--format=%(refname) %(upstream) %(upstream:track)",
                "refs/heads",
            ],
        )
        .is_ok_and(|refs| {
            !refs.is_empty()
                && refs.lines().all(|line| {
                    line.split_whitespace().count() >= 2
                        && !line.contains("ahead")
                        && !line.contains("[gone]")
                })
        })
        && git::line(
            dir,
            &["for-each-ref", "--format=%(refname)", "refs/agentpack"],
        )
        .as_deref()
            == Ok("")
        && git::line(dir, &["stash", "list"]).as_deref() == Ok("")
        && git::line(dir, &["status", "--porcelain"]).as_deref() == Ok("")
}

fn clean_move_refs(dir: &Path, now: SystemTime, moves: &Moves, event: &mut obs::Event) {
    let mut args = vec!["for-each-ref", "--format=%(refname) %(objectname) %(committerdate:unix)"];
    args.extend(MOVE_REFS);
    let Ok(refs) = git::line(dir, &args) else {
        return;
    };
    for line in refs.lines() {
        let Some((reference, info)) = line.split_once(' ') else {
            continue;
        };
        let Some((object, stamp)) = info.split_once(' ') else {
            continue;
        };
        let Ok(seconds) = stamp.parse::<u64>() else {
            continue;
        };
        if SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(seconds))
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age >= DAY)
        {
            let Some(id) = MOVE_REFS.iter().find_map(|prefix| reference.strip_prefix(prefix)) else {
                continue;
            };
            let Some(_reservation) = moves.reserve(id) else {
                continue;
            };
            if let Err(error) = git::line(dir, &["update-ref", "-d", reference, object]) {
                event.fail(&error);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn cleanup_preserves_in_flight_move_refs() {
    if !git::available() {
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    let run = |args: &[&str]| git::line(dir, args).unwrap();
    run(&["init", "-q", "--template="]);
    run(&["config", "core.hooksPath", ""]);
    let tree = run(&["mktree"]);
    let date = "2000-01-01T00:00:00Z";
    let oid = git::run_env(
        dir,
        git::TIMEOUT,
        &[
            ("GIT_AUTHOR_NAME", "Test"),
            ("GIT_AUTHOR_EMAIL", "test@example.com"),
            ("GIT_AUTHOR_DATE", date),
            ("GIT_COMMITTER_NAME", "Test"),
            ("GIT_COMMITTER_EMAIL", "test@example.com"),
            ("GIT_COMMITTER_DATE", date),
        ],
        &["commit-tree", &tree, "-m", "old snapshot"],
    )
    .unwrap();
    let live_out = "refs/agentpack/moves/session-out";
    let live_in = "refs/agentpack/incoming/session-in";
    let abandoned = "refs/agentpack/incoming/session-abandoned";
    for reference in [live_out, live_in, abandoned] {
        run(&["update-ref", reference, oid.trim()]);
    }
    let moves = Moves::default();
    let outgoing = moves.reserve("session-out").unwrap();
    let incoming = moves.reserve("session-in").unwrap();
    let mut event = obs::Event::new("test-node", "gateway", "background", NAME, "");
    let now = SystemTime::now();
    clean_move_refs(dir, now, &moves, &mut event);
    let refs = || run(&["for-each-ref", "--format=%(refname)", "refs/agentpack"]);
    assert_eq!(refs(), format!("{live_in}\n{live_out}"));
    drop((outgoing, incoming));
    clean_move_refs(dir, now, &moves, &mut event);
    assert!(refs().is_empty());
}

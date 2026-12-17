use super::{apps, checkout, *};
use serde::Deserialize;
use std::{path::PathBuf, time::Duration};

const FAILED: &str = "Couldn't remove or forget the checkout.";
const MOVE_REF: &str = "refs/agentpack/moves/";

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Input {
    directories: Vec<String>,
    force: bool,
}

#[derive(Serialize)]
struct Removal {
    directory: String,
    removed: bool,
    forgotten: bool,
    error: &'static str,
}

#[derive(Deserialize)]
struct Session {
    id: String,
    directory: PathBuf,
    worktree_of: String,
    transport: String,
    ended_at: i64,
    closed_at: i64,
    conversation_state: String,
}

fn sessions(db: &mut Handle) -> Result<Vec<Session>, Failure> {
    let mut sessions = Vec::new();
    bound_rows(db, DB_PREPARE, b"SELECT json_object('id',id,'directory',directory,'worktree_of',worktree_of,'transport',transport,'ended_at',ended_at,'closed_at',closed_at,'conversation_state',conversation_state) FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND hidden=0 AND directory<>''", &[], 1, |row| {
        sessions.push(serde_json::from_str(&db_string(row)?).map_err(|_| "invalid project session")?);
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    Ok(sessions)
}

pub(in crate::gateway) fn remove_checkouts(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    let input: Input = read(request)?;
    let sessions = sessions(g.db)?;
    let mut results = Vec::with_capacity(input.directories.len());
    for directory in input.directories {
        let mut result = Removal {
            directory,
            removed: false,
            forgotten: false,
            error: "",
        };
        match remove_one(g, &sessions, Path::new(&result.directory), input.force) {
            Ok(removed) => {
                result.removed = removed;
                result.forgotten = !removed;
            }
            Err(problem) => {
                record_failure(g, problem);
                result.error = problem;
            }
        }
        results.push(result);
    }
    super::json(serde_json::json!({"results": results}))
}

fn remove_one(
    g: &mut Gateway,
    sessions: &[Session],
    directory: &Path,
    force: bool,
) -> Result<bool, &'static str> {
    if !directory.is_absolute() || directory.to_string_lossy().contains('\0') {
        return Err("folder path must be absolute");
    }
    let root = checkout::canonical(directory).map_err(|_| FAILED)?;
    if !root.is_dir() {
        return Err(FAILED);
    }
    let listing = checkout::git(&root, &["worktree", "list", "--porcelain", "-z"]);
    if listing.is_none() && root.join(".git").symlink_metadata().is_ok() {
        return Err(FAILED);
    }
    let mut entries = checkout::worktrees(listing.as_deref().unwrap_or_default()).peekable();
    let main = entries.peek().map(|entry| entry.path);
    let found = entries.find(|entry| {
        entry.available
            && (entry.path == root
                || entry.path == directory
                || (cfg!(windows) && checkout::canonical(entry.path).ok().as_ref() == Some(&root)))
    });
    let inside: Vec<_> = sessions
        .iter()
        .filter(|s| {
            s.directory.starts_with(&root)
                || checkout::canonical(&s.directory).is_ok_and(|path| path.starts_with(&root))
        })
        .collect();
    if !force
        && inside
            .iter()
            .any(|session| session.closed_at == 0 && session.transport == "acp")
    {
        return Err("open_chat");
    }
    let is_main = found.as_ref().is_some_and(|entry| Some(entry.path) == main);
    if found.is_none() || is_main {
        let mut forget = vec![directory, &root];
        if is_main {
            forget.extend(inside.iter().map(|s| s.directory.as_path()).filter(|dir| {
                checkout::git(dir, &["rev-parse", "--show-toplevel"])
                    .and_then(|path| checkout::canonical(Path::new(path.trim())).ok())
                    .as_ref()
                    == Some(&root)
            }));
        }
        let folders = serde_json::to_string(&forget).map_err(|_| FAILED)?;
        let key = format!("forgotten_checkout:{}", root.display());
        transaction(g.db, true, |db| {
            exec(db, &[b"UPDATE sessions SET hidden=1 WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND directory IN (SELECT value FROM json_each(?))", &text_param(&folders)])?;
            exec(db, &[b"INSERT OR IGNORE INTO node_settings(node_id,key) VALUES ((SELECT node_id FROM local_node WHERE id=1),?)", &text_param(&key)])
        }).map_err(|_| FAILED)?;
        return Ok(false);
    }
    let entry = found.ok_or(FAILED)?;
    let main = main.ok_or(FAILED)?;
    let common = checkout::common_dir(main).ok_or(FAILED)?;
    if checkout::common_dir(&root).as_ref() != Some(&common) {
        return Err(FAILED);
    }
    let dirty = dirty(&root)?;
    if !force && dirty {
        return Err("dirty");
    }
    let managed = managed_slug(g, directory, &root)?;
    for session in &inside {
        let moving = format!("{MOVE_REF}{}", session.id);
        if [&session.directory, Path::new(&session.worktree_of)]
            .into_iter()
            .filter(|path| path.is_absolute())
            .any(|path| checkout::git(path, &["rev-parse", "-q", "--verify", &moving]).is_some())
        {
            return Err(FAILED);
        }
    }
    if inside.iter().any(|session| {
        session.ended_at == 0 && matches!(session.transport.as_str(), "" | "terminal" | "shell")
    }) {
        return Err("a terminal is open in this worktree");
    }
    if let Some(slug) = &managed {
        if inside.iter().any(|session| {
            session.ended_at == 0
                && session.transport == "acp"
                && session.conversation_state == "working"
        }) {
            return Err(FAILED);
        }
        check_untracked_size(&root)?;
        if !valid_park_slug(slug) {
            return Err(FAILED);
        }
    }
    if force || managed.is_some() {
        for session in inside
            .iter()
            .filter(|s| s.ended_at == 0 && s.transport == "acp")
        {
            stop_agent(g.archive.home, &session.id)?;
        }
    }
    apps::stop_in(g, &root).map_err(|_| FAILED)?;
    if let Some(slug) = &managed {
        park(&root, slug, entry.branch)?;
    }
    let mut args = vec!["worktree", "remove"];
    if force || managed.is_some() {
        args.push("--force");
    }
    let root = root.to_str().ok_or(FAILED)?;
    args.extend(["--", root]);
    checkout::git(main, &args).ok_or(FAILED)?;
    Ok(true)
}

fn managed_slug(
    g: &mut Gateway,
    directory: &Path,
    canonical: &Path,
) -> Result<Option<String>, &'static str> {
    const SETTING: &[u8] = b"SELECT value FROM node_settings WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND key=?";
    let roots =
        scalar(g.db, SETTING, &[&text_param("workspace_folder_roots")]).map_err(|_| FAILED)?;
    let mut roots: Vec<PathBuf> = roots
        .as_deref()
        .and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or_default();
    if let Some(root) =
        scalar(g.db, SETTING, &[&text_param("workspace_folder")]).map_err(|_| FAILED)?
    {
        roots.push(root.into());
    }
    roots.push(g.archive.home.to_owned());
    for root in roots.into_iter().filter(|path| path.is_absolute()) {
        let root = root.join("worktrees");
        let relative = directory
            .strip_prefix(&root)
            .ok()
            .map(Path::to_owned)
            .or_else(|| {
                let root = checkout::canonical(&root).ok()?;
                canonical.strip_prefix(root).ok().map(Path::to_owned)
            });
        if let Some(relative) = relative {
            let mut parts = relative.components();
            if let (
                Some(std::path::Component::Normal(_)),
                Some(std::path::Component::Normal(slug)),
            ) = (parts.next(), parts.next())
            {
                if parts.next().is_some() {
                    return Err(FAILED);
                }
                return slug
                    .to_str()
                    .map(|name| Some(name.to_owned()))
                    .ok_or(FAILED);
            }
        }
    }
    Ok(None)
}

fn stop_agent(home: &Path, id: &str) -> Result<(), &'static str> {
    if !id.starts_with("session-")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(FAILED);
    }
    let endpoint = match worker_conversation::WorkerRecord::load(home, id) {
        Ok(record) => record,
        Err(_)
            if home
                .join("network")
                .join("sessions")
                .join(id)
                .join("worker.json")
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(());
        }
        Err(_) => return Err(FAILED),
    };
    let response = lifecycle::local_client(Duration::from_secs(5))
        .post(format!("http://{}/stop", endpoint.address))
        .header("Authorization", format!("Bearer {}", endpoint.secret))
        .send_empty()
        .map_err(|_| FAILED)?;
    response.status().is_success().then_some(()).ok_or(FAILED)
}

fn dirty(root: &Path) -> Result<bool, &'static str> {
    checkout::git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
    )
    .map(|status| !status.is_empty())
    .ok_or(FAILED)
}

fn valid_park_slug(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn check_untracked_size(root: &Path) -> Result<(), &'static str> {
    let names =
        checkout::git(root, &["ls-files", "-z", "--others", "--exclude-standard"]).ok_or(FAILED)?;
    let mut bytes = 0u64;
    for name in names.split_terminator('\0') {
        let entry = root.join(name).symlink_metadata().map_err(|_| FAILED)?;
        if entry.is_file() {
            bytes = bytes.saturating_add(entry.len());
        }
        if bytes > 100 << 20 {
            return Err(FAILED);
        }
    }
    Ok(())
}

fn park(root: &Path, slug: &str, branch: &str) -> Result<(), &'static str> {
    if !dirty(root)? {
        return Ok(());
    }
    let head = checkout::git(root, &["rev-parse", "--verify", "HEAD"]).ok_or(FAILED)?;
    let temp = tempfile::tempdir().map_err(|_| FAILED)?;
    let index = temp.path().join("index");
    let git = |args: &[&str]| checkout::git_index(root, args, Some(&index)).ok_or(FAILED);
    git(&["read-tree", head.trim()])?;
    git(&["add", "-A"])?;
    let tree = git(&["write-tree"])?;
    let message = if branch.is_empty() {
        "agentpack".to_owned()
    } else {
        format!("agentpack {branch}")
    };
    let commit = git(&[
        "commit-tree",
        tree.trim(),
        "-p",
        head.trim(),
        "-m",
        &message,
    ])?;
    let reference = format!("refs/agentpack/park/{slug}");
    git(&["cat-file", "-e", &format!("{}^{{commit}}", commit.trim())])?;
    git(&["update-ref", &reference, commit.trim()])?;
    if git(&["rev-parse", "-q", "--verify", &reference])?.trim() == commit.trim() {
        Ok(())
    } else {
        Err(FAILED)
    }
}

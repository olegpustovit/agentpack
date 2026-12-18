use super::*;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

const SLOW: Duration = Duration::from_secs(120);
static RESTORING: Mutex<()> = Mutex::new(());

struct Location {
    root: PathBuf,
    workspace: String,
    branch: String,
    reference: String,
}

// A saved chat identifies the missing checkout even when Git no longer lists it.
fn location(db: &mut Handle, home: &Path, row: &saved_sessions::SessionRow) -> Option<Location> {
    if row.worktree_of.is_empty()
        || row.directory.is_empty()
        || !Path::new(&row.directory).is_absolute()
    {
        return None;
    }
    let directory = PathBuf::from(paths::clean(&row.directory));
    let workspace = trusted_workspaces(db, home)
        .into_iter()
        .find(|folder| git::inside_worktrees(folder, &row.directory))?;
    let managed = PathBuf::from(git::worktrees_root(&workspace));
    let mut parts = directory.strip_prefix(&managed).ok()?.components();
    let project = parts.next()?.as_os_str();
    let slug = parts.next()?.as_os_str().to_str()?;
    Some(Location {
        root: managed.join(project).join(slug),
        workspace,
        branch: format!("ap/{slug}"),
        reference: format!("{PARK_PREFIX}{slug}"),
    })
}

// Restore only a trusted checkout. Keep the park ref until Git has applied it and state has its new folder identity.
pub(in crate::gateway) fn restore(
    db: &mut Handle,
    home: &Path,
    row: &saved_sessions::SessionRow,
) -> Result<(), String> {
    let directory = Path::new(&row.directory);
    if row.worktree_of.is_empty() || row.directory.is_empty() || directory.is_dir() {
        return Ok(());
    }
    let Some(location) = location(db, home, row) else {
        return Ok(());
    };
    let _guard = RESTORING.lock().unwrap();
    match location.root.symlink_metadata() {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("stat parked worktree: {error}")),
    }
    let main = Path::new(&row.worktree_of);
    let project = git::line(main, &["rev-parse", "--show-toplevel"])?;
    let project = Path::new(&project);
    let expected = git::project_hash(&project.to_string_lossy());
    if location
        .root
        .parent()
        .and_then(Path::file_name)
        .and_then(|part| part.to_str())
        != Some(&expected)
    {
        return Err("parked worktree does not belong to this project".into());
    }
    let root = location
        .root
        .to_str()
        .ok_or("invalid parked worktree path")?;
    let reference = location.reference;
    git::line(project, &["check-ref-format", &reference])?;
    let snapshot = git::line(
        project,
        &[
            "rev-parse",
            "-q",
            "--verify",
            &format!("{reference}^{{commit}}"),
        ],
    )
    .ok();
    let branch = snapshot
        .as_ref()
        .and_then(|snap| git::line(project, &["log", "-1", "--pretty=%s", snap]).ok())
        .and_then(|msg| msg.strip_prefix("agentpack ").map(str::to_owned))
        .filter(|name| !name.starts_with('-') && !name.is_empty())
        .unwrap_or(location.branch);
    let branch_ref = format!("refs/heads/{branch}");
    git::line(project, &["check-ref-format", &branch_ref])?;
    let branch_head = git::line(project, &["rev-parse", "-q", "--verify", &branch_ref]).ok();
    let parent = snapshot
        .as_ref()
        .map(|snap| git::line(project, &["rev-parse", &format!("{snap}^")]))
        .transpose()?;
    let available = branch_head.is_some()
        && (parent.is_none() || parent == branch_head)
        && !git::list(project)?
            .iter()
            .any(|entry| entry.branch == branch);
    let workspace = Path::new(&location.workspace).join("worktrees");
    files::private_dir(&workspace)?;
    files::create_inside(
        &workspace,
        location
            .root
            .parent()
            .unwrap()
            .strip_prefix(&workspace)
            .map_err(|e| e.to_string())?,
    )?;
    if available {
        git::run(project, SLOW, &["worktree", "add", "--", root, &branch])?;
    } else if let Some(parent) = parent {
        git::run(
            project,
            SLOW,
            &["worktree", "add", "--detach", "--", root, &parent],
        )?;
    } else {
        return Err("worktree is gone and has no park snapshot".into());
    }
    if let Some(snap) = &snapshot {
        git::run(
            &location.root,
            SLOW,
            &[
                "restore",
                &format!("--source={snap}"),
                "--worktree",
                "--",
                ".",
            ],
        )?;
    }
    files::copy_includes(project, &location.root)?;
    files::create_inside(
        &location.root,
        directory
            .strip_prefix(&location.root)
            .map_err(|e| e.to_string())?,
    )?;
    if location.root.join(".gitmodules").is_file() {
        git::run(&location.root, SLOW, &["submodule", "update", "--init"])?;
    }
    let expected = git::worktree_main(&location.workspace, &row.directory)?;
    if paths::clean(&expected.main) != paths::clean(&row.worktree_of) {
        return Err("restored worktree does not belong to this project".into());
    }
    let folder_id = presence::folder_id(directory).map_err(|e| e.to_string())?;
    let mut updated = false;
    bound_rows(db, DB_PREPARE, b"UPDATE sessions SET folder_id=? WHERE id=? AND directory=? AND ended_at>0 AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING 1", &[
        &text_param(&folder_id), &text_param(&row.id), &text_param(&row.directory),
    ], 1, |cells| {
        updated = take_integer(cells)? == 1;
        Ok(())
    })?;
    if !updated {
        return Err("session unavailable".into());
    }
    if let Some(snap) = snapshot {
        git::line(project, &["update-ref", "-d", &reference, &snap])?;
    }
    Ok(())
}

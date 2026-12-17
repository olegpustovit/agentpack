// Chat worktrees: the workspace folder and clean-up settings.
use super::*;
use serde::Deserialize;
use sessions::paths;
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
    let body = serde_json::to_string(
        &serde_json::json!({ "error": crate::state::obs::redact_text(message) }),
    )
    .unwrap_or_default();
    json_response(saved_sessions::escape_json(&body) + "\n").with_status_code(status)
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

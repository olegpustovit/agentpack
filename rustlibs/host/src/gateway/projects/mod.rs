use super::*;
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;

pub(in crate::gateway) mod apps;
pub(crate) mod apps_config;
pub(super) mod artifacts;
pub(crate) mod checkout;
pub(super) use apps::{apps, environment, logs, offline_apps, reap_apps};
mod command;
pub(crate) mod pack;
pub(super) use pack::move_pack;
pub(super) mod package_edit;
mod packages;
pub(in crate::gateway) mod protected;
mod remove;
pub(in crate::gateway) mod rows;
mod snapshot;
pub(super) use packages::{mcp_command, package_latest, packages};
pub(super) use remove::remove_checkouts;
pub(super) use rows::projects;
mod files;
pub(crate) mod global;
pub(crate) mod library;
mod mcp_bindings;
pub(super) use library::{
    agentpack, agentpacks, catalog, conflict, delete_library_item, draft_state, drafts, latest,
    library_packages, rename_agentpack, resolve_conflict, restore, restore_preview, review_draft,
    save_agentpack, save_package, spawn_catalog_refresh, PackageCatalog,
};
mod omp;
pub(super) use files::tracked_files;
pub(super) use omp::{Overlay, Settings, models, settings};

fn json_string(value: impl Serialize) -> Result<String, Failure> {
    Ok(serde_json::to_string(&value)
        .map_err(|_| UNAVAILABLE)?
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029"))
}

fn json(value: impl Serialize) -> Result<Reply, Failure> {
    let mut body = json_string(value)?;
    body.push('\n');
    Ok(json_response(body))
}

fn read<T: DeserializeOwned>(request: &mut Request) -> Result<T, Failure> {
    let mut bytes = Vec::new();
    request
        .as_reader()
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| (400, "invalid request"))?;
    let mut decoder = serde_json::Deserializer::from_slice(&bytes);
    let value = T::deserialize(&mut decoder).map_err(|_| (400, "invalid request"))?;
    decoder
        .end()
        .map_err(|_| (400, "expected one JSON object"))?;
    if bytes.len() as u64 > BODY_LIMIT {
        return Err((400, "invalid request"));
    }
    Ok(value)
}

fn scalar(db: &mut Handle, sql: &[u8], params: &[&[u8]]) -> Result<Option<String>, Failure> {
    let mut result = None;
    bound_rows(db, DB_PREPARE, sql, params, 1, |row| {
        result = Some(db_string(row)?);
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    Ok(result)
}

fn trace_parent(g: &Gateway) -> String {
    let event = g.logs.hook.current.borrow();
    let event = event.lock().unwrap();
    format!("00-{}-{}-01", event.trace_id, event.span_id)
}

fn record_failure(g: &Gateway, message: &'static str) {
    g.logs.hook.current.borrow().lock().unwrap().fail(message);
}

#[cfg(unix)]
fn folder_identity(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = path.metadata().ok()?;
    meta.is_dir().then(|| format!("{:x}", meta.ino()))
}

#[cfg(windows)]
fn folder_identity(path: &Path) -> Option<String> {
    use std::{
        fs::OpenOptions,
        mem::MaybeUninit,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, GetFileInformationByHandle,
    };
    let dir = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let mut info = MaybeUninit::uninit();
    if unsafe { GetFileInformationByHandle(dir.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    (info.dwFileAttributes & 0x10 != 0).then(|| {
        format!(
            "{:x}:{:x}:{:x}",
            info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        )
    })
}

fn recent_directory(db: &mut Handle, directory: &Path) -> Result<bool, Failure> {
    let Some(identity) = folder_identity(directory) else {
        return Ok(false);
    };
    let sql = b"SELECT folder_id FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND hidden=0 AND transport<>'shell' AND directory=? ORDER BY last_used DESC,id DESC LIMIT 1";
    Ok(
        scalar(db, sql, &[&text_param(&directory.to_string_lossy())])?.as_deref()
            == Some(&identity),
    )
}

fn crew_workspace(
    db: &mut Handle,
    home: &Path,
    directory: &Path,
    account: Option<&str>,
) -> Result<bool, Failure> {
    let Some((id, account)) = directory
        .file_name()
        .and_then(|part| part.to_str())
        .zip(account)
    else {
        return Ok(false);
    };
    if directory.parent() != Some(home.join("crew/agents").as_path()) || !directory.is_dir() {
        return Ok(false);
    }
    scalar(db, b"SELECT id FROM crew_agents WHERE id=? AND account=? AND coalesce(json_extract(spec,'$.retired_at'),0)=0", &[&text_param(id), &text_param(account)])
        .map(|row| row.is_some())
}

fn known_project_directory(g: &mut Gateway, call: &Call, directory: &Path) -> Result<bool, Failure> {
    project_access(g, call)(g.db, g.archive.home, directory)
}

// Capture caller identity here so worktree discovery can run on a request worker.
fn project_access(g: &mut Gateway, call: &Call) -> impl Fn(&mut Handle, &Path, &Path) -> Result<bool, Failure> + use<> {
    let browser = matches!(call.caller, Caller::Browser | Caller::Peer { forwarded: true, account: true });
    let actor = account(g.db, call).ok().filter(|actor| actor.owner && !actor.incarnation.is_empty());
    move |db, home, directory| {
        if !directory.is_absolute() { return Ok(false); }
        if recent_directory(db, directory)? || browser && checkout::recognized(db, directory)? {
            return Ok(true);
        }
        crew_workspace(db, home, directory, actor.as_ref().map(|actor| actor.incarnation.as_str()))
    }
}

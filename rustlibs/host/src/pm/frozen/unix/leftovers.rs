use super::generation::{open_lock, private_dir, Builder};
use crate::{
    gateway::sessions::paths::requires_user_access,
    launch::{
        codex::generation as codex,
        files::{read_regular, write_private},
    },
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const MARKER: &str = ".agentpack-project";
const INTERVAL: Duration = Duration::from_secs(60);
type SweepKey = (PathBuf, &'static str);
static SWEEPS: Mutex<BTreeMap<SweepKey, Option<Instant>>> = Mutex::new(BTreeMap::new());

pub(super) fn mark(project: &Path, builder: &Builder, command: &str) {
    let mut marker = project.as_os_str().as_encoded_bytes().to_vec();
    marker.push(b'\n');
    let staging = builder.modes.parent().unwrap();
    let write = |path| {
        if write_marker(path, builder.owner, &marker).is_err() {
            crate::state::obs::command_failure(&[command.into()]);
        }
    };
    write(staging);
    if let Ok(base) = codex::homes_base() {
        write(&base.join(builder.state.file_name().unwrap()));
    }
}

fn write_marker(directory: &Path, owner: u32, marker: &[u8]) -> Result<(), String> {
    match directory.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        _ => private_dir(directory, owner).map_err(super::super::launch_error)?,
    }
    let path = directory.join(MARKER);
    if read_regular(&path)?.as_deref() != Some(marker) {
        write_private(&path, marker)?;
    }
    Ok(())
}

pub(super) fn sweep(home: &Path, owner: u32, launch: bool) -> Result<(), ()> {
    let (temp, staging) = (std::env::temp_dir(), crate::libraries::staging_parent());
    let mut stage = sweep_parent(&temp, "agentpack-", None, owner, launch);
    if staging != temp {
        stage = stage.and(sweep_parent(&staging, "agentpack-", None, owner, launch));
    }
    let codex = codex::homes_base()
        .map_err(|_| ())
        .and_then(|base| sweep_parent(&base, "", Some(home), owner, launch));
    stage.and(codex).and(sweep_downloads(&home.join("cache")))
}

/// A download cut off by its process exiting leaves its folder in the cache.
fn sweep_downloads(cache: &Path) -> Result<(), ()> {
    // Far longer than any download may take, so one in progress is never touched.
    const STALE: Duration = Duration::from_secs(24 * 60 * 60);
    if requires_user_access(cache) {
        return Ok(());
    }
    let entries = match fs::read_dir(cache) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(()),
    };
    let mut result = Ok(());
    for entry in entries.flatten() {
        let stale = entry
            .file_name()
            .as_bytes()
            .starts_with(b".agentpack-pkg-")
            && entry.metadata().is_ok_and(|info| {
                info.is_dir()
                    && info
                        .modified()
                        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > STALE))
            });
        // Another process may remove it first.
        if stale && fs::remove_dir_all(entry.path()).is_err() && entry.path().exists() {
            result = Err(());
        }
    }
    result
}

fn sweep_parent(
    parent: &Path,
    prefix: &'static str,
    codex: Option<&Path>,
    owner: u32,
    launch: bool,
) -> Result<(), ()> {
    if !parent.is_absolute() || requires_user_access(parent) {
        return Ok(());
    }
    if codex.is_some() && parent.symlink_metadata().is_ok_and(|info| !info.is_dir()) {
        return Ok(());
    }
    let parent = match parent.canonicalize() {
        Ok(parent) => parent,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(()),
    };
    if requires_user_access(&parent)
        || std::env::var_os("AGENTPACK_TEST_HOME").is_some_and(|root| {
            !Path::new(&root)
                .canonicalize()
                .is_ok_and(|root| parent.starts_with(root))
        })
    {
        return Ok(());
    }
    let key = (parent, prefix);
    if launch {
        let mut sweeps = SWEEPS.lock().unwrap();
        if sweeps
            .get(&key)
            .is_some_and(|next| next.is_none_or(|next| Instant::now() < next))
        {
            return Ok(());
        }
        sweeps.insert(key.clone(), None);
    }
    let result = scan(&key.0, prefix, codex, owner);
    if launch {
        SWEEPS
            .lock()
            .unwrap()
            .insert(key, Some(Instant::now() + INTERVAL));
    }
    result
}

fn scan(parent: &Path, prefix: &str, codex: Option<&Path>, owner: u32) -> Result<(), ()> {
    let mut result = Ok(());
    for entry in fs::read_dir(parent).map_err(|_| ())? {
        let Ok(entry) = entry else {
            result = Err(());
            continue;
        };
        let name = entry.file_name();
        if !name.to_str().is_some_and(|name| name.starts_with(prefix)) {
            continue;
        }
        let directory = entry.path();
        let marker = directory.join(MARKER);
        if requires_user_access(&marker) || private_dir(&directory, owner).is_err() {
            continue;
        }
        let Some(project) = deleted_project(&marker) else {
            continue;
        };
        let state = codex.map(|home| home.join("projects").join(name));
        if remove(&directory, &marker, &project, state.as_deref(), owner).is_err() {
            result = Err(());
        }
    }
    result
}

fn deleted_project(marker: &Path) -> Option<PathBuf> {
    let marker = read_regular(marker).ok()??;
    let project = PathBuf::from(OsStr::from_bytes(
        marker.strip_suffix(b"\n").unwrap_or(&marker),
    ));
    (project.is_absolute()
        && !requires_user_access(&project)
        && matches!(project.try_exists(), Ok(false)))
    .then_some(project)
}

fn remove(
    directory: &Path,
    marker: &Path,
    project: &Path,
    codex_state: Option<&Path>,
    owner: u32,
) -> Result<(), ()> {
    let mut leases = Vec::new();
    let mut codex_homes = Vec::new();
    for mode in fs::read_dir(directory).map_err(|_| ())? {
        let mode = mode.map_err(|_| ())?;
        if !mode.file_type().map_err(|_| ())?.is_dir() {
            continue;
        }
        let mode = mode.path();
        private_dir(&mode, owner).map_err(|_| ())?;
        for entry in fs::read_dir(mode).map_err(|_| ())? {
            let entry = entry.map_err(|_| ())?;
            let path = entry.path();
            if path.extension() == Some(OsStr::new("lease")) {
                let lease = open_lock(&path, owner, false).map_err(|_| ())?;
                match lease.try_lock() {
                    Ok(()) => leases.push(lease),
                    Err(fs::TryLockError::WouldBlock) => return Ok(()),
                    Err(_) => return Err(()),
                }
            } else if codex_state.is_some() && codex::generation_name(&path) {
                private_dir(&path, owner).map_err(|_| ())?;
                codex_homes.push(path);
            }
        }
    }
    if let Some(state) = codex_state {
        if !codex_homes.is_empty() && requires_user_access(state) {
            return Ok(());
        }
        for root in codex_homes {
            if !codex::can_retire_orphan(&root, state).map_err(|_| ())? {
                return Ok(());
            }
        }
    }
    // Hold every lease while removing, and recheck in case the project was recreated.
    if deleted_project(marker).as_deref() == Some(project) {
        fs::remove_dir_all(directory).map_err(|_| ())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_download_folders_are_swept() {
        let cache = tempfile::tempdir().unwrap();
        let [old, fresh, entry] = [".agentpack-pkg-old", ".agentpack-pkg-new", "entry"]
            .map(|name| cache.path().join(name));
        for path in [&old, &fresh, &entry] {
            fs::create_dir(path).unwrap();
            fs::write(path.join("file"), "x").unwrap();
        }
        let past = std::time::SystemTime::now() - Duration::from_secs(48 * 60 * 60);
        for path in [&old, &entry] {
            fs::File::open(path).unwrap().set_modified(past).unwrap();
        }
        assert_eq!(sweep_downloads(cache.path()), Ok(()));
        assert!(!old.exists() && fresh.exists() && entry.exists());
    }
}

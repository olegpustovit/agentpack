use super::{io_error, libraries, publication, rejected, unsupported, Error};
#[cfg(unix)]
use super::leftovers;
use crate::launch::files::LockedFile;
use super::fsops;
#[cfg(unix)]
use rustix::fs::{openat, Mode, OFlags, CWD};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

// The Go definition lock precedes its per-mode publisher lock.
pub(super) struct Builder {
    pub(super) modes: PathBuf,
    pub(super) home: PathBuf,
    pub(super) state: PathBuf,
    _definition: Arc<LockedFile>,
    _publisher: LockedFile,
    pub(super) owner: u32,
    pub(super) component: String,
}

pub(super) struct LeasedPair {
    pub(super) active: PathBuf,
    pub(super) candidate: PathBuf,
    _active: LockedFile,
    _candidate: Option<LockedFile>,
    _publication_guard: Option<LockedFile>,
}

pub(super) const PUBLICATION_JOURNAL: &str = "staging-default.publish";

pub(super) struct Reservation {
    pub(super) root: PathBuf,
    guard_path: PathBuf,
    owner: u32,
    _lease: LockedFile,
}

impl Builder {
    pub(super) fn open(project: &Path) -> Result<Self, Error> {
        Self::open_with(project, "default", false)
    }

    pub(super) fn open_launch(project: &Path, component: &str) -> Result<Self, Error> {
        Self::open_with(project, component, true)
    }

    fn open_with(project: &Path, component: &str, create: bool) -> Result<Self, Error> {
        let owner = fsops::owner();
        let (home, state, modes) = locations(project)?;
        let projects = state.parent().unwrap();
        let directory = |path: &Path| {
            if create {
                fsops::create_private_dir(path, true)
                    .map_err(|error| io_error(path, error))?;
            }
            private_dir(path, owner)
        };
        let lock = |path: &Path| {
            if !create {
                return exclusive(path, owner);
            }
            let file = open_lock_with(path, owner, true, false)?;
            file.lock().map_err(|error| io_error(path, error))?;
            Ok(file)
        };
        for path in [projects, &state] {
            directory(path)?;
        }
        let definition = Arc::new(lock(&state.join("mutation.lock"))?);
        super::transaction::recover_definition(project, &state)?;
        check_definition_journal(&home, state.file_name().unwrap().to_str().unwrap())?;
        publication::recover(&state, owner)?;
        directory(modes.parent().unwrap())?;
        directory(&modes)?;
        Self::open_mode(home, state, modes, definition, owner, component, create)
    }

    pub(super) fn for_mode(&self, component: &str) -> Result<Self, Error> {
        Self::open_mode(
            self.home.clone(),
            self.state.clone(),
            self.modes.clone(),
            self._definition.clone(),
            self.owner,
            component,
            true,
        )
    }

    fn open_mode(
        home: PathBuf,
        state: PathBuf,
        modes: PathBuf,
        definition: Arc<LockedFile>,
        owner: u32,
        component: &str,
        create: bool,
    ) -> Result<Self, Error> {
        let publisher_path = state.join(format!("staging-{component}.lock"));
        let publisher = if create {
            let file = open_lock_with(&publisher_path, owner, true, false)?;
            file.lock().map_err(|error| io_error(&publisher_path, error))?;
            file
        } else {
            exclusive(&publisher_path, owner)?
        };
        if create {
            open_lock_with(
                &modes.join(format!("{component}.current.lock")),
                owner,
                true,
                false,
            )?;
        }
        Ok(Self {
            modes,
            home,
            state,
            _definition: definition,
            _publisher: publisher,
            owner,
            component: component.to_owned(),
        })
    }

    pub(super) fn lease(&self, root: &Path) -> Result<Option<LockedFile>, Error> {
        lease_recorded(&self.modes, &self.component, root, self.owner)
    }

    pub(super) fn tidy(&self, command: &str, wait: Duration, published: bool) {
        let command = std::ffi::OsString::from(command);
        let background_command = command.clone();
        let modes = self.modes.clone();
        let state = self.state.clone();
        let home = self.home.clone();
        let owner = self.owner;
        let component = self.component.clone();
        let (completed, receiver) = if wait.is_zero() {
            (None, None)
        } else {
            let (completed, receiver) = std::sync::mpsc::channel();
            (Some(completed), Some(receiver))
        };
        let result = std::thread::Builder::new()
            .name("launch-staging-cleanup".into())
            .spawn(move || {
                let failed = published && reclaim(&modes, &state, &home, owner, &component).is_err();
                #[cfg(unix)]
                let failed = leftovers::sweep(&home, owner, wait.is_zero()).is_err() || failed;
                if failed {
                    crate::state::obs::command_failure(&[background_command]);
                }
                if let Some(completed) = completed {
                    let _ = completed.send(());
                }
            });
        if result.is_err() {
            crate::state::obs::command_failure(&[command]);
        } else if let Some(receiver) = receiver {
            let _ = receiver.recv_timeout(wait);
        }
    }

    pub(super) fn pointer(&self) -> PathBuf {
        self.modes.join(format!("{}.current", self.component))
    }

    pub(super) fn publication_guard(&self) -> Result<LockedFile, Error> {
        let path = self.pointer().with_extension("current.lock");
        let guard = open_lock(&path, self.owner, false)?;
        guard.lock().map_err(|error| io_error(&path, error))?;
        Ok(guard)
    }

    pub(super) fn lease_pair(
        &self,
        candidate: &std::ffi::OsStr,
        publish: bool,
    ) -> Result<LeasedPair, Error> {
        let candidate = candidate
            .to_str()
            .filter(|name| generation_name(name))
            .ok_or_else(|| rejected("invalid default-mode generation name"))?;
        let guard_path = self.pointer().with_extension("current.lock");
        let guard = open_lock(&guard_path, self.owner, false)?;
        if publish {
            guard.try_lock()
        } else {
            guard.try_lock_shared()
        }
        .map_err(|error| io_error(&guard_path, error.into()))?;
        let active_name = read_pointer(&self.modes, self.owner)?;
        let active = self.modes.join(active_name);
        let candidate = self.modes.join(candidate);
        if !publish && active == candidate {
            return Err(rejected(
                "materialization record requires an inactive generation",
            ));
        }
        private_dir(&active, self.owner)?;
        private_dir(&candidate, self.owner)?;
        let active_lease = active.with_extension("lease");
        let active_file = open_lock(&active_lease, self.owner, false)?;
        active_file
            .try_lock_shared()
            .map_err(|error| io_error(&active_lease, error.into()))?;
        let candidate_file = (active != candidate)
            .then(|| exclusive(&candidate.with_extension("lease"), self.owner))
            .transpose()?;
        Ok(LeasedPair {
            active,
            candidate,
            _active: active_file,
            _candidate: candidate_file,
            _publication_guard: publish.then_some(guard),
        })
    }

    pub(super) fn reserve(&self) -> Result<Reservation, Error> {
        let guard_path = self.pointer().with_extension("current.lock");
        let guard = open_lock(&guard_path, self.owner, false)?;
        guard
            .try_lock_shared()
            .map_err(|error| io_error(&guard_path, error.into()))?;
        // Go gives every generation a decimal suffix under the mode's pointer guard.
        for _ in 0..8 {
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(|error| rejected(error.to_string()))?;
            let root = self.modes.join(format!(
                "{}-g-{}",
                self.component,
                u64::from_ne_bytes(random)
            ));
            match fsops::create_private_dir(&root, false) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error(&root, error)),
            }
            let lease_path = root.with_extension("lease");
            let lease = match open_lock(&lease_path, self.owner, true) {
                Ok(lease) => lease,
                Err(error) => {
                    fs::remove_dir(&root).map_err(|error| io_error(&root, error))?;
                    return Err(error);
                }
            };
            if let Err(error) = lease.try_lock_shared() {
                fs::remove_dir(&root).map_err(|error| io_error(&root, error))?;
                // Leave the lease inode in place while another descriptor may own it.
                return Err(io_error(&lease_path, error.into()));
            }
            return Ok(Reservation {
                root,
                guard_path,
                owner: self.owner,
                _lease: lease,
            });
        }
        Err(rejected("could not reserve a unique staging generation"))
    }
}

pub(super) fn locations(project: &Path) -> Result<(PathBuf, PathBuf, PathBuf), Error> {
    let hash = super::provenance::hex(&Sha256::digest(project.as_os_str().as_encoded_bytes())[..8]);
    let home =
        libraries::agentpack_home().ok_or_else(|| rejected("cannot find the Agentpack home"))?;
    let state = home.join("projects").join(&hash);
    let root = match std::env::var_os("AGENTPACK_STAGING_ROOT") {
        Some(path) if Path::new(&path).is_absolute() => {
            PathBuf::from(path).join("projects").join(&hash)
        }
        Some(_) => return Err(unsupported("staging root must be absolute")),
        None => libraries::staging_parent().join(format!("agentpack-{hash}")),
    };
    Ok((home, state, root.join("modes")))
}

pub(super) fn lease_recorded(
    modes: &Path,
    component: &str,
    root: &Path,
    owner: u32,
) -> Result<Option<LockedFile>, Error> {
    if root.parent() != Some(modes)
        || !root
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| matches_generation(name, component))
    {
        return Ok(None);
    }
    let guard_path = modes.join(format!("{component}.current.lock"));
    if !intact(root, &guard_path)? {
        return Ok(None);
    }
    let guard = open_lock(&guard_path, owner, false)?;
    guard
        .lock_shared()
        .map_err(|error| io_error(&guard_path, error))?;
    lease_root(root, owner)
}

/// Whether a generation is still whole. macOS deletes files unused for days from its temp directory,
/// starting with the empty locks: what lost one is rebuilt.
fn intact(root: &Path, guard: &Path) -> Result<bool, Error> {
    Ok(super::exists(root)? && super::exists(&root.with_extension("lease"))? && super::exists(guard)?)
}

fn lease_root(root: &Path, owner: u32) -> Result<Option<LockedFile>, Error> {
    // A reclaimer may have removed it before the guard was held.
    if !super::exists(root)? {
        return Ok(None);
    }
    private_dir(root, owner)?;
    let path = root.with_extension("lease");
    let file = open_lock(&path, owner, false)?;
    match file.try_lock_shared() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(error) => Err(io_error(&path, error.into())),
    }
}

pub fn lease_published(
    modes: &Path,
    state: &Path,
    component: &str,
) -> Result<Option<(PathBuf, LockedFile)>, String> {
    published(modes, state, component).map_err(super::super::launch_error)
}

fn published(
    modes: &Path,
    state: &Path,
    component: &str,
) -> Result<Option<(PathBuf, LockedFile)>, Error> {
    let pointer = modes.join(format!("{component}.current"));
    if !super::exists(&pointer)? {
        return Ok(None);
    }
    let owner = fsops::owner();
    private_dir(modes, owner)?;
    let guard_path = pointer.with_extension("current.lock");
    if !intact(&modes.join(read_pointer_file(&pointer, owner, component)?), &guard_path)? {
        return Ok(None);
    }
    let guard = open_lock(&guard_path, owner, false)?;
    guard
        .lock_shared()
        .map_err(|error| io_error(&guard_path, error))?;
    if component == "default" && super::exists(&state.join(PUBLICATION_JOURNAL))? {
        return Err(rejected("staging publication is pending recovery"));
    }
    let name = read_pointer_file(&pointer, owner, component)?;
    let root = modes.join(name);
    let lease = lease_root(&root, owner)?
        .ok_or_else(|| rejected("staging generation named by the pointer is unavailable"))?;
    Ok(Some((root, lease)))
}

#[cfg(any(target_os = "linux", test))]
pub fn lock_publication_reader(
    home: &Path,
    hash: &str,
    owner: u32,
) -> io::Result<Option<LockedFile>> {
    fn lock(home: &Path, hash: &str, owner: u32) -> Result<Option<LockedFile>, Error> {
        let state = home.join("projects").join(hash);
        let lock_path = state.join("mutation.lock");
        let journal = state.join(PUBLICATION_JOURNAL);
        if !super::exists(&lock_path)? {
            if super::exists(&journal)? {
                return Err(rejected("staging publication is missing its mutation lock"));
            }
            return Ok(None);
        }
        let definition = open_lock(&lock_path, owner, false)?;
        definition
            .try_lock_shared()
            .map_err(|error| io_error(&lock_path, error.into()))?;
        if !super::exists(&journal)? {
            return Ok(Some(definition));
        }
        drop(definition);
        let definition = exclusive(&lock_path, owner)?;
        check_definition_journal(home, hash)?;
        publication::recover(&state, owner)?;
        Ok(Some(definition))
    }
    lock(home, hash, owner).map_err(|error| match error {
        Error::Unsupported(message) | Error::Refused(message) => io::Error::other(message),
    })
}
#[cfg(any(target_os = "linux", test))]
pub(crate) fn lock_preflight_publication(state: &Path) -> Result<Option<LockedFile>, String> {
    let read = || -> Result<Option<LockedFile>, Error> {
        let path = state.join("mutation.lock");
        let guard = if super::exists(&path)? {
            let guard = open_lock(&path, fsops::owner(), false)?;
            guard.lock_shared().map_err(|error| io_error(&path, error))?;
            Some(guard)
        } else {
            None
        };
        if super::exists(&state.join(PUBLICATION_JOURNAL))? {
            return Err(rejected("staging publication was interrupted; run agentpack sync to recover it"));
        }
        Ok(guard)
    };
    read().map_err(super::super::launch_error)
}

fn reclaim(modes: &Path, state: &Path, home: &Path, owner: u32, component: &str) -> Result<(), Error> {
    let pointer = modes.join(format!("{component}.current"));
    let guard_path = pointer.with_extension("current.lock");
    for entry in fs::read_dir(modes).map_err(|error| io_error(modes, error))? {
        let entry = entry.map_err(|error| io_error(modes, error))?;
        let name = entry.file_name();
        let Some(name) = name
            .to_str()
            .filter(|name| matches_generation(name, component))
        else {
            continue;
        };
        let root = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let guard = open_lock(&guard_path, owner, false)?;
        if guard.try_lock().is_err() {
            continue;
        }
        if (component == "default" && super::exists(&state.join(PUBLICATION_JOURNAL))?)
            || super::exists(&pointer)? && read_pointer_file(&pointer, owner, component)? == name
        {
            continue;
        }
        let lease_path = root.with_extension("lease");
        let Ok(lease) = open_lock(&lease_path, owner, false) else {
            continue;
        };
        if lease.try_lock().is_err() {
            continue;
        }
        drop(guard);
        if !can_reclaim(&root) || named_by_record(state, &root, component)? {
            continue;
        }
        crate::launch::grok::retire_home(state, home, component, name)
            .map_err(|error| io_error(&root, error))?;
        fs::remove_dir_all(&root).map_err(|error| io_error(&root, error))?;
        let guard = open_lock(&guard_path, owner, false)?;
        guard.lock().map_err(|error| io_error(&guard_path, error))?;
        fs::remove_file(&lease_path).map_err(|error| io_error(&lease_path, error))?;
    }
    Ok(())
}

fn can_reclaim(root: &Path) -> bool {
    let path = root.join(".staged.json");
    let Ok(data) = super::document(&path) else {
        return false;
    };
    let Some(data) = data else { return false };
    let Ok(roots) =
        serde_json::from_slice::<std::collections::BTreeMap<String, serde::de::IgnoredAny>>(&data)
    else {
        return false;
    };
    use crate::launch::registry::{by_target, HARNESSES};
    if roots.len() != 1 && roots.len() != HARNESSES.len()
        || roots.keys().any(|target| by_target(target).is_none() && target != crate::launch::managed::TARGET)
    {
        return false;
    }
    if roots.contains_key("codex") {
        // Legacy generations may have run Codex inside the staged bundle.
        let codex = root.join("codex-home");
        match codex.symlink_metadata() {
            Ok(info) if info.is_dir() => {
                return ["auth.json", "sessions", "archived_sessions", "app-server-control"].iter()
                    .all(|name| !super::exists(&codex.join(name)).unwrap_or(true));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            _ => return false,
        }
    }
    true
}

pub(super) fn named_by_record(state: &Path, root: &Path, component: &str) -> Result<bool, Error> {
    #[derive(serde::Deserialize)]
    struct Record {
        root: PathBuf,
    }
    for entry in fs::read_dir(state).map_err(|error| io_error(state, error))? {
        let entry = entry.map_err(|error| io_error(state, error))?;
        let filename = entry.file_name();
        let filename = filename.to_string_lossy();
        if filename != format!("synced-{component}.json")
            && !(filename.starts_with(&format!("launch-sync-{component}."))
                && filename.ends_with(".state"))
        {
            continue;
        }
        if super::document(&entry.path())?
            .and_then(|data| serde_json::from_slice::<Record>(&data).ok())
            .is_some_and(|record| record.root == root)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_definition_journal(home: &Path, hash: &str) -> Result<(), Error> {
    let journal = home
        .join("registry/transactions")
        .join(format!("{hash}.json"));
    if super::exists(&journal)? {
        return Err(unsupported("project has a pending Go definition journal"));
    }
    Ok(())
}

pub(super) fn generation_name(name: &str) -> bool {
    matches_generation(name, "default")
}

pub(super) fn matches_generation(name: &str, component: &str) -> bool {
    name.strip_prefix(component)
        .and_then(|suffix| suffix.strip_prefix("-g-"))
        .is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
}

pub(super) fn read_pointer(modes: &Path, owner: u32) -> Result<String, Error> {
    read_pointer_file(&modes.join("default.current"), owner, "default")
}

pub(super) fn read_pointer_file(
    pointer: &Path,
    owner: u32,
    component: &str,
) -> Result<String, Error> {
    let mut name = String::new();
    let file = open_lock(pointer, owner, false)?;
    (&*file)
        .take(1025)
        .read_to_string(&mut name)
        .map_err(|error| io_error(pointer, error))?;
    if name.len() > 1024 || !matches_generation(name.trim(), component) {
        return Err(rejected(format!(
            "invalid staging generation pointer {}",
            pointer.display()
        )));
    }
    Ok(name.trim().to_owned())
}

impl Reservation {
    pub(super) fn into_lease(self) -> (PathBuf, LockedFile) {
        (self.root, self._lease)
    }

    pub(super) fn discard(self) -> Result<(), Error> {
        fs::remove_dir_all(&self.root).map_err(|error| io_error(&self.root, error))?;
        let guard = open_lock(&self.guard_path, self.owner, false)?;
        // Keep the generation lease through tree removal and unlink under the exclusive guard.
        guard.lock().map_err(|error| io_error(&self.guard_path, error))?;
        let lease = self.root.with_extension("lease");
        fs::remove_file(&lease).map_err(|error| io_error(&lease, error))?;
        drop(self);
        Ok(())
    }
}

pub(super) fn private_dir(path: &Path, owner: u32) -> Result<(), Error> {
    let info = path
        .symlink_metadata()
        .map_err(|error| io_error(path, error))?;
    if !info.is_dir() || !fsops::owned(path, &info, owner) {
        return Err(rejected(format!(
            "unsafe staging directory {}",
            path.display()
        )));
    }
    Ok(())
}

pub(super) fn exclusive(path: &Path, owner: u32) -> Result<LockedFile, Error> {
    let lock = open_lock(path, owner, false)?;
    lock.try_lock()
        .map_err(|error| io_error(path, error.into()))?;
    Ok(lock)
}

pub(super) fn open_lock(path: &Path, owner: u32, create: bool) -> Result<LockedFile, Error> {
    open_lock_with(path, owner, create, create)
}

fn open_lock_with(path: &Path, owner: u32, create: bool, exclusive: bool) -> Result<LockedFile, Error> {
    #[cfg(unix)]
    let file = {
        let mut flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        flags.set(OFlags::CREATE, create);
        flags.set(OFlags::EXCL, exclusive);
        File::from(openat(CWD, path, flags, Mode::RUSR | Mode::WUSR).map_err(|error| io_error(path, error.into()))?)
    };
    #[cfg(windows)]
    let file = crate::platform::open_private(path, create, exclusive).map_err(|error| io_error(path, error))?;
    let info = file.metadata().map_err(|error| io_error(path, error))?;
    if !info.is_file() || !fsops::owned(path, &info, owner) {
        return Err(rejected(format!("unsafe staging lock {}", path.display())));
    }
    Ok(LockedFile(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_reader_keeps_a_pending_publication_unchanged() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let hash = "0123456789abcdef";
        let state = home.join("projects").join(hash);
        fs::create_dir_all(&state).unwrap();
        let owner = fsops::owner();
        let lock = open_lock(&state.join("mutation.lock"), owner, true).unwrap();
        let read = lock_preflight_publication(&state).unwrap().unwrap();
        assert!(lock.try_lock().is_err());
        drop(read);
        let journal = state.join(PUBLICATION_JOURNAL);
        fs::write(&journal, b"unfinished fixture").unwrap();
        assert_eq!(lock_preflight_publication(&state).err().unwrap(),
            "staging publication was interrupted; run agentpack sync to recover it");
        assert_eq!(fs::read(journal).unwrap(), b"unfinished fixture");
    }

    #[test]
    fn published_reader_holds_named_mode_lease() {
        let scratch = tempfile::tempdir().unwrap();
        let directory = scratch.path();
        let owner = fsops::owner();
        let root = directory.join("debug-0b8e9e99-g-1");
        fs::create_dir(&root).unwrap();
        fs::write(
            directory.join("debug-0b8e9e99.current"),
            b"debug-0b8e9e99-g-1\n",
        )
        .unwrap();
        open_lock(&directory.join("debug-0b8e9e99.current.lock"), owner, true).unwrap();
        let reclaimer = open_lock(&root.with_extension("lease"), owner, true).unwrap();
        let (selected, lease) = lease_published(directory, directory, "debug-0b8e9e99")
            .unwrap()
            .unwrap();
        assert_eq!(selected, root);
        assert!(matches!(
            reclaimer.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(lease);
        reclaimer.try_lock().unwrap();
        fs::remove_file(root.with_extension("lease")).unwrap();
        assert!(lease_published(directory, directory, "debug-0b8e9e99").unwrap().is_none());
        assert!(lease_recorded(directory, "debug-0b8e9e99", &root, owner).unwrap().is_none());
    }

    #[test]
    fn reclaimer_keeps_current_recorded_and_leased_generations() {
        let scratch = tempfile::tempdir().unwrap();
        let owner = fsops::owner();
        let modes = scratch.path().join("modes");
        let state = scratch.path().join("state");
        fs::create_dir(&modes).unwrap();
        fs::create_dir(&state).unwrap();
        open_lock(&modes.join("default.current.lock"), owner, true).unwrap();
        let create = |id| {
            let root = modes.join(format!("default-g-{id}"));
            fs::create_dir(&root).unwrap();
            fs::write(root.join(".staged.json"), br#"{"claude":{}}"#).unwrap();
            let lease = open_lock(&root.with_extension("lease"), owner, true).unwrap();
            (root, lease)
        };
        let (current, _) = create(1);
        let (recorded, _) = create(2);
        let (live, lease) = create(3);
        let (unused, _) = create(4);
        let (recovery, _) = create(5);
        let (full, _) = create(6);
        let (legacy, _) = create(7);
        let (incomplete, _) = create(8);
        let inventory: std::collections::BTreeMap<_, _> = crate::launch::registry::HARNESSES.iter()
            .map(|harness| (harness.target(), serde_json::json!({}))).collect();
        for root in [&full, &legacy] {
            fs::write(root.join(".staged.json"), serde_json::to_vec(&inventory).unwrap()).unwrap();
        }
        fs::remove_file(incomplete.join(".staged.json")).unwrap();
        fs::create_dir(legacy.join("codex-home")).unwrap();
        fs::write(legacy.join("codex-home/auth.json"), b"unmirrored fixture").unwrap();
        let shared = scratch.path().join("shared/grok");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("auth.json"), b"mirrored fixture").unwrap();
        let companion = |root: &Path, contents: &[u8]| {
            let home = state.join("grok-homes/default").join(root.file_name().unwrap());
            fs::create_dir_all(&home).unwrap();
            fs::write(home.join("auth.json"), contents).unwrap();
            home
        };
        let leased_home = companion(&live, b"mirrored fixture");
        let mirrored_home = companion(&unused, b"mirrored fixture");
        let recovery_home = companion(&recovery, b"pending fixture");
        fs::write(modes.join("default.current"), b"default-g-1\n").unwrap();
        fs::write(
            state.join("launch-sync-default.claude.state"),
            serde_json::json!({"root":recorded}).to_string(),
        )
        .unwrap();
        lease.lock_shared().unwrap();
        reclaim(&modes, &state, scratch.path(), owner, "default").unwrap();
        assert!(current.is_dir() && recorded.is_dir() && live.is_dir());
        assert!(!unused.exists() && !unused.with_extension("lease").exists());
        assert!(!full.exists() && !full.with_extension("lease").exists());
        assert!(legacy.is_dir() && incomplete.is_dir());
        assert!(leased_home.is_dir());
        assert!(!mirrored_home.exists());
        assert!(!recovery.exists() && recovery_home.is_dir());
        let inherited_descriptor = lease.try_clone().unwrap();
        drop(lease);
        reclaim(&modes, &state, scratch.path(), owner, "default").unwrap();
        assert!(!live.exists() && !leased_home.exists());
        drop(inherited_descriptor);
    }
}

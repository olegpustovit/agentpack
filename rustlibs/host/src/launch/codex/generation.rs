use std::{
    env,
    fs,
    io,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::launch::files::{
    create_private_directory, lock_file, private_dir, read_regular, validate_dir, write_private, LockedFile,
};

use super::daemon::can_retire_codex;

use super::Credentials;

const MAX_SOCKET: usize = if cfg!(target_os = "macos") { 104 } else { 108 };
pub(super) const CONTROL_SOCKET: &str = "app-server-control/app-server-control.sock";
const LEASE: &str = "lease";

pub(crate) fn lease_for_observation(
    project: &Path,
    mode: &str,
    generation: &Path,
    root: &Path,
) -> Result<Option<LockedFile>, String> {
    if root == generation.join("codex-home") {
        return Ok(None);
    }
    #[cfg(windows)]
    let state = crate::cli::definition::state_dir(
        &crate::libraries::agentpack_home().ok_or("cannot find the Agentpack home")?, project,
    );
    #[cfg(unix)]
    let state = Path::new("");
    if root.parent() != Some(&homes(project, mode, &pointer(&state, mode))?) || !generation_name(root) {
        return Err("Codex home pointer points outside its mode".into());
    }
    let lease = lock_file(&root.with_extension(LEASE))?;
    lease.lock_shared().map_err(|error| error.to_string())?;
    validate_dir(root)?;
    Ok(Some(lease))
}

pub(crate) struct Home {
    pub root: PathBuf,
    pointer: PathBuf,
    _lease: LockedFile,
    published: bool,
}

impl Home {
    pub fn reserve(project: &Path, state: &Path, mode: &str) -> Result<Self, String> {
        let pointer = pointer(state, mode);
        let dir = homes(project, mode, &pointer)?;
        let parent = dir.parent().unwrap();
        #[cfg(unix)]
        private_dir(parent)?;
        #[cfg(windows)]
        {
            // Go and Rust share this container. The mode directory owns the private ACL.
            fs::create_dir_all(parent)
                .and_then(|()| crate::platform::staging::open(parent, true))
                .map_err(|error| format!("open Codex short home parent: {error}"))?;
        }
        private_dir(pointer.parent().unwrap())?;
        private_dir(&dir)?;
        let guard = lock_file(&pointer.with_extension("current.lock"))?;
        guard.lock_shared().map_err(|error| error.to_string())?;
        let mut random = [0; 4];
        for _ in 0..8 {
            getrandom::fill(&mut random).map_err(|error| error.to_string())?;
            let root = dir.join(format!("g-{}", u32::from_ne_bytes(random)));
            if root.as_os_str().len() + 1 + CONTROL_SOCKET.len() >= MAX_SOCKET {
                return Err("Codex home exceeds the local socket path limit".into());
            }
            match create_private_directory(&root) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("reserve Codex home: {error}")),
            }
            let lease_path = root.with_extension(LEASE);
            match lock_file(&lease_path).and_then(|lease| {
                lease.try_lock_shared().map_err(|error| error.to_string())?;
                Ok(lease)
            }) {
                Ok(lease) => {
                    return Ok(Self {
                        root,
                        pointer,
                        _lease: lease,
                        published: false,
                    })
                }
                Err(error) => {
                    fs::remove_dir(&root).map_err(|error| error.to_string())?;
                    return Err(error);
                }
            }
        }
        Err("could not reserve a unique Codex home".into())
    }

    pub fn current(project: &Path, stage: &Path, state: &Path, mode: &str) -> Result<Option<Self>, String> {
        let pointer = pointer(state, mode);
        if !pointer.parent().unwrap().exists() {
            return Ok(None);
        }
        let guard = lock_file(&pointer.with_extension("current.lock"))?;
        guard.lock_shared().map_err(|error| error.to_string())?;
        let Some(data) = read_regular(&pointer)? else {
            return Ok(None);
        };
        let data = std::str::from_utf8(&data).map_err(|_| "invalid Codex home pointer")?;
        let root = PathBuf::from(data.trim());
        if root.parent() != Some(&homes(project, mode, &pointer)?) || !generation_name(&root) {
            return Err("Codex home pointer points outside its mode".into());
        }
        if !root.exists() {
            return Ok(None);
        }
        validate_dir(&root)?;
        let Some(bound) = read_regular(&binding(&pointer))? else {
            return Ok(None);
        };
        let mut expected = root.as_os_str().as_encoded_bytes().to_vec();
        expected.push(0);
        expected.extend_from_slice(stage.as_os_str().as_encoded_bytes());
        if expected != bound {
            return Ok(None);
        }
        let lease = lock_file(&root.with_extension(LEASE))?;
        match lease.try_lock_shared() {
            Ok(()) => Ok(Some(Self {
                root,
                pointer,
                _lease: lease,
                published: true,
            })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(error) => Err(format!("lease Codex home: {error}")),
        }
    }

    pub(super) fn reclaim_alongside_launch(&self, credentials: Credentials) {
        let pointer = self.pointer.clone();
        let directory = self.root.parent().unwrap().to_owned();
        if std::thread::Builder::new()
            .name("codex-home-cleanup".into())
            .spawn(move || {
                if reclaim(&pointer, &directory, &credentials).is_err() {
                    crate::state::obs::command_failure(&["codex".into()]);
                }
            })
            .is_err()
        {
            crate::state::obs::command_failure(&["codex".into()]);
        }
    }

    pub fn publication_guard(&self) -> Result<LockedFile, String> {
        let guard = lock_file(&self.pointer.with_extension("current.lock"))?;
        guard.lock().map_err(|error| error.to_string())?;
        Ok(guard)
    }

    pub fn publication_files(&self, stage: &Path) -> [(PathBuf, Vec<u8>); 2] {
        let mut bound = self.root.as_os_str().as_encoded_bytes().to_vec();
        bound.push(0);
        bound.extend_from_slice(stage.as_os_str().as_encoded_bytes());
        let mut current = self.root.as_os_str().as_encoded_bytes().to_vec();
        current.push(b'\n');
        [(binding(&self.pointer), bound), (self.pointer.clone(), current)]
    }

    pub fn retain(&mut self) {
        self.published = true;
    }

    pub fn publish(&mut self, stage: &Path) -> Result<(), String> {
        let _guard = self.publication_guard()?;
        for (path, data) in self.publication_files(stage) {
            write_private(&path, &data)?;
        }
        self.retain();
        Ok(())
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if !self.published {
            let result = fs::remove_dir_all(&self.root)
                .and_then(|()| fs::remove_file(self.root.with_extension(LEASE)));
            if result.is_err() {
                crate::state::obs::command_failure(&["codex".into()]);
            }
        }
    }
}

fn reclaim(pointer: &Path, directory: &Path, credentials: &Credentials) -> Result<(), String> {
    validate_dir(directory)?;
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let root = entry.path();
        if !generation_name(&root) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let guard = lock_file(&pointer.with_extension("current.lock"))?;
        if guard.try_lock().is_err() {
            continue;
        }
        let Some(current) = read_regular(pointer)? else {
            return Ok(());
        };
        let current = Path::new(
            std::str::from_utf8(&current)
                .map_err(|_| "invalid Codex home pointer")?
                .trim(),
        );
        if current.parent() != Some(directory) || !generation_name(current) {
            return Err("Codex home pointer points outside its mode".into());
        }
        if current == root {
            continue;
        }
        let lease = root.with_extension(LEASE);
        let file = lock_file(&lease)?;
        if file.try_lock().is_err() {
            continue;
        }
        drop(guard);
        validate_dir(&root)?;
        if !can_retire_codex(&root) {
            continue;
        }
        credentials.reconcile(&root)?;
        fs::remove_dir_all(&root)
            .and_then(|()| fs::remove_file(lease))
            .map_err(|error| format!("remove retired Codex home: {error}"))?;
    }
    Ok(())
}

fn pointer(state: &Path, mode: &str) -> PathBuf {
    let component = crate::cli::definition::mode_component(mode);
    state.join("codex-generations").join(format!("{component}.current"))
}

fn binding(pointer: &Path) -> PathBuf {
    pointer.with_extension("stage")
}

pub(crate) fn generation_name(root: &Path) -> bool {
    root.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("g-"))
        .is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
}

#[cfg(unix)]
pub(crate) fn can_retire_orphan(root: &Path, state: &Path) -> Result<bool, String> {
    Ok(super::credentials::orphan_store_is_durable(root, state)? && can_retire_codex(root))
}

#[cfg(unix)]
pub(crate) fn homes_base() -> Result<PathBuf, String> {
    let candidate = env::var_os("AGENTPACK_STAGING_ROOT")
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .and_then(|root| root.canonicalize().ok())
        .map(|root| root.join("ap-c"));
    Ok(match candidate {
        Some(base)
            if base.as_os_str().len() + 1 + 16 + 1 + 10 + 1 + 12 + 1 + CONTROL_SOCKET.len() < MAX_SOCKET =>
        {
            base
        }
        _ => Path::new("/var/tmp")
            .canonicalize()
            .or_else(|_| env::temp_dir().canonicalize())
            .map_err(|error| format!("resolve Codex short home parent: {error}"))?
            .join("ap-c"),
    })
}

#[cfg(unix)]
fn homes(project: &Path, mode: &str, _: &Path) -> Result<PathBuf, String> {
    let base = homes_base()?;
    if !base.exists() {
        match fs::create_dir(&base) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(format!("create Codex short home base: {error}")),
        }
    }
    if !base.symlink_metadata().is_ok_and(|info| info.is_dir()) {
        return Err("Codex short home base is not a directory".into());
    }
    let hash = Sha256::digest(project.as_os_str().as_encoded_bytes());
    let hash: String = hash[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    let mut component = crate::cli::definition::mode_component(mode);
    if component.len() > 10 {
        component = component.rsplit_once('-').unwrap().1.to_owned();
    }
    Ok(base.join(hash).join(component))
}

#[cfg(windows)]
fn homes(project: &Path, mode: &str, pointer: &Path) -> Result<PathBuf, String> {
    let hash = Sha256::digest(project.as_os_str().as_encoded_bytes());
    let hash: String = hash[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    let digest = Sha256::digest(format!("{hash}\0{mode}"));
    let key: String = digest[..4].iter().map(|byte| format!("{byte:02x}")).collect();
    if let Some(data) = read_regular(pointer)? {
        let root = Path::new(std::str::from_utf8(&data).map_err(|_| "invalid Codex home pointer")?.trim());
        if let Some(parent) = root.parent().filter(|parent| {
            root.is_absolute() && generation_name(root)
                && parent.file_name().is_some_and(|name| name == key.as_str())
                && parent.parent().and_then(Path::file_name).is_some_and(|name| name == "a")
        }) {
            validate_dir(parent)?;
            return Ok(parent.to_owned());
        }
    }
    Ok(env::temp_dir().join("a").join(key))
}

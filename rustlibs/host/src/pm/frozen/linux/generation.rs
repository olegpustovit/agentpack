use super::{Error, io_error, libraries, publication, rejected, unsupported};
use rustix::fs::{CWD, Mode, OFlags, openat};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, File},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

// The Go definition lock precedes its per-mode publisher lock.
pub(super) struct Builder {
    pub(super) modes: PathBuf,
    pub(super) home: PathBuf,
    pub(super) state: PathBuf,
    _definition: File,
    _publisher: File,
    pub(super) owner: u32,
}

pub(super) struct LeasedPair {
    pub(super) active: PathBuf,
    pub(super) candidate: PathBuf,
    _active: File,
    _candidate: Option<File>,
    _publication_guard: Option<File>,
}

pub(super) const PUBLICATION_JOURNAL: &str = "staging-default.publish";

pub(super) struct Reservation<'a> {
    pub(super) root: PathBuf,
    builder: &'a Builder,
    _lease: File,
}

impl Builder {
    pub(super) fn open(project: &Path) -> Result<Self, Error> {
        let owner = rustix::process::geteuid().as_raw();
        let hash: String = Sha256::digest(project.as_os_str().as_encoded_bytes())[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let home = libraries::agentpack_home()
            .ok_or_else(|| rejected("cannot find the Agentpack home"))?;
        let projects = home.join("projects");
        let state = projects.join(&hash);
        for path in [&projects, &state] {
            private_dir(path, owner)?;
        }
        let definition = exclusive(&state.join("mutation.lock"), owner)?;
        check_definition_journal(&home, &hash)?;
        let publisher = exclusive(&state.join("staging-default.lock"), owner)?;
        publication::recover(&state, owner)?;
        let root = match std::env::var_os("AGENTPACK_STAGING_ROOT") {
            Some(path) if Path::new(&path).is_absolute() => {
                PathBuf::from(path).join("projects").join(&hash)
            }
            Some(_) => return Err(unsupported("staging root must be absolute")),
            None => std::env::temp_dir().join(format!("agentpack-{hash}")),
        };
        private_dir(&root, owner)?;
        let modes = root.join("modes");
        private_dir(&modes, owner)?;
        Ok(Self {
            modes,
            home,
            state,
            _definition: definition,
            _publisher: publisher,
            owner,
        })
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
        let guard_path = self.modes.join("default.current.lock");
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

    pub(super) fn reserve(&self) -> Result<Reservation<'_>, Error> {
        let guard_path = self.modes.join("default.current.lock");
        let guard = open_lock(&guard_path, self.owner, false)?;
        guard
            .try_lock_shared()
            .map_err(|error| io_error(&guard_path, error.into()))?;
        // Go gives every generation a decimal suffix under the mode's pointer guard.
        for _ in 0..8 {
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(|error| rejected(error.to_string()))?;
            let root = self
                .modes
                .join(format!("default-g-{}", u64::from_ne_bytes(random)));
            match DirBuilder::new().mode(0o700).create(&root) {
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
                builder: self,
                _lease: lease,
            });
        }
        Err(rejected("could not reserve a unique staging generation"))
    }
}

pub(crate) fn lock_publication_reader(
    home: &Path,
    hash: &str,
    owner: u32,
) -> io::Result<Option<File>> {
    fn lock(home: &Path, hash: &str, owner: u32) -> Result<Option<File>, Error> {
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
    name.strip_prefix("default-g-").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    })
}

pub(super) fn read_pointer(modes: &Path, owner: u32) -> Result<String, Error> {
    let pointer = modes.join("default.current");
    let mut name = String::new();
    open_lock(&pointer, owner, false)?
        .take(1025)
        .read_to_string(&mut name)
        .map_err(|error| io_error(&pointer, error))?;
    if name.len() > 1024 || !generation_name(name.trim()) {
        return Err(rejected("invalid default-mode generation pointer"));
    }
    Ok(name.trim().to_owned())
}

impl Reservation<'_> {
    pub(super) fn discard(self) -> Result<(), Error> {
        fs::remove_dir_all(&self.root).map_err(|error| io_error(&self.root, error))?;
        let guard_path = self.builder.modes.join("default.current.lock");
        let guard = open_lock(&guard_path, self.builder.owner, false)?;
        // Keep the generation lease through tree removal and unlink under the exclusive guard.
        guard.lock().map_err(|error| io_error(&guard_path, error))?;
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
    if !info.is_dir() || info.uid() != owner || info.mode() & 0o022 != 0 {
        return Err(rejected(format!(
            "unsafe staging directory {}",
            path.display()
        )));
    }
    Ok(())
}

pub(super) fn exclusive(path: &Path, owner: u32) -> Result<File, Error> {
    let lock = open_lock(path, owner, false)?;
    lock.try_lock()
        .map_err(|error| io_error(path, error.into()))?;
    Ok(lock)
}

fn open_lock(path: &Path, owner: u32, create: bool) -> Result<File, Error> {
    let mut flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    if create {
        flags |= OFlags::CREATE | OFlags::EXCL;
    }
    let fd = openat(CWD, path, flags, Mode::RUSR | Mode::WUSR)
        .map_err(|error| io_error(path, error.into()))?;
    let file = File::from(fd);
    let info = file.metadata().map_err(|error| io_error(path, error))?;
    if !info.is_file() || info.uid() != owner || info.mode() & 0o022 != 0 {
        return Err(rejected(format!("unsafe staging lock {}", path.display())));
    }
    Ok(file)
}

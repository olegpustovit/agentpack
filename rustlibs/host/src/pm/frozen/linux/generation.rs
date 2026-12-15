use super::{io_error, libraries, rejected, unsupported, Error};
use rustix::fs::{openat, Mode, OFlags, CWD};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

// The Go definition lock precedes its per-mode publisher lock.
pub(super) struct Builder {
    pub(super) modes: PathBuf,
    _definition: File,
    _publisher: File,
    owner: u32,
}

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
        let journal = home
            .join("registry/transactions")
            .join(format!("{hash}.json"));
        if super::exists(&journal)? {
            return Err(unsupported("project has a pending Go definition journal"));
        }
        let publisher = exclusive(&state.join("staging-default.lock"), owner)?;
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
            _definition: definition,
            _publisher: publisher,
            owner,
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

fn private_dir(path: &Path, owner: u32) -> Result<(), Error> {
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

fn exclusive(path: &Path, owner: u32) -> Result<File, Error> {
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

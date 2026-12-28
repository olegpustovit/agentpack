use std::{
    fs::File,
    io::{self, Read, Write},
    ops::Deref,
    path::Path,
};

#[cfg(unix)]
use std::{fs::{DirBuilder, OpenOptions}, os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt}};

#[cfg(unix)]
pub(super) fn validate_dir(path: &Path) -> Result<(), String> {
    let info = path
        .symlink_metadata()
        .map_err(|error| format!("inspect {}: {error}", path.display()))?;
    if !info.is_dir()
        || info.uid() != rustix::process::geteuid().as_raw()
        || info.mode() & 0o022 != 0
    {
        return Err(format!("unsafe private directory {}", path.display()));
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn validate_dir(path: &Path) -> Result<(), String> {
    crate::platform::staging::open(path, true)
        .and_then(|file| crate::platform::validate_private(&file, true))
        .map_err(|error| format!("inspect private directory {}: {error}", path.display()))
}

#[cfg(unix)]
pub(super) fn private_dir(path: &Path) -> Result<(), String> {
    DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    validate_dir(path)
}

#[cfg(windows)]
pub(super) fn private_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    crate::platform::private_directory(path)
}

pub struct LockedFile(pub(crate) File);

impl Deref for LockedFile {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for LockedFile {
    fn drop(&mut self) {
        // A fork can keep the descriptor alive until the child execs.
        let _ = self.0.unlock();
    }
}

#[cfg(unix)]
pub(super) fn lock_file(path: &Path) -> Result<LockedFile, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .map_err(|error| format!("open lock {}: {error}", path.display()))?;
    let info = file.metadata().map_err(|error| error.to_string())?;
    if !info.is_file()
        || info.uid() != rustix::process::geteuid().as_raw()
        || info.mode() & 0o022 != 0
    {
        return Err(format!("unsafe file lock {}", path.display()));
    }
    Ok(LockedFile(file))
}

#[cfg(windows)]
pub(super) fn lock_file(path: &Path) -> Result<LockedFile, String> {
    crate::platform::open_private(path, true, false)
        .map(LockedFile)
        .map_err(|error| format!("open lock {}: {error}", path.display()))
}

pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap();
    #[cfg(unix)]
    let file = tempfile::NamedTempFile::new_in(parent);
    #[cfg(windows)]
    let file = crate::platform::staging::private_temp(parent);
    let mut file = file.map_err(|error| format!("prepare {}: {error}", path.display()))?;
    file.write_all(data)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|error| format!("write {}: {error}", path.display()))?;
    file.persist(path)
        .map_err(|error| format!("replace {}: {}", path.display(), error.error))?;
    Ok(())
}

pub(crate) fn read_regular(path: &Path) -> Result<Option<Vec<u8>>, String> {
    read_regular_up_to(path, 8 << 20)
}

pub(super) fn read_regular_up_to(path: &Path, max: u64) -> Result<Option<Vec<u8>>, String> {
    #[cfg(unix)]
    let opened = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path);
    #[cfg(windows)]
    let opened = crate::platform::staging::open(path, false);
    let file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    if !file.metadata().is_ok_and(|info| info.is_file() && info.len() <= max) {
        return Err(format!("{} must be a bounded regular file", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    if bytes.len() as u64 > max {
        return Err(format!("{} exceeds the file size limit", path.display()));
    }
    Ok(Some(bytes))
}

pub(super) fn create_private_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return DirBuilder::new().mode(0o700).create(path);
    #[cfg(windows)]
    crate::platform::create_directory_exclusive(path)
}

#[cfg(unix)]
pub(super) use std::os::unix::fs::symlink as directory_link;
#[cfg(windows)]
pub(super) use crate::platform::staging::directory_link;

#[cfg(unix)]
pub(super) fn same_file(left: &Path, right: &Path) -> bool {
    left.metadata().ok().zip(right.metadata().ok())
        .is_some_and(|(left, right)| (left.dev(), left.ino()) == (right.dev(), right.ino()))
}
#[cfg(windows)]
pub(super) use crate::platform::staging::same_file;

pub(super) fn different_volume(error: &io::Error) -> bool {
    #[cfg(unix)]
    let code = libc::EXDEV;
    #[cfg(windows)]
    let code = windows_sys::Win32::Foundation::ERROR_NOT_SAME_DEVICE as i32;
    error.raw_os_error() == Some(code)
}

/// Like write_private, with a private parent directory for a new credential store.
pub fn atomic_write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("missing parent directory")?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    write_private(path, data)
}

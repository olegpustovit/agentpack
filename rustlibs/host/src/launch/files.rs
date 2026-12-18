use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    ops::Deref,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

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

pub(super) fn private_dir(path: &Path) -> Result<(), String> {
    DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    validate_dir(path)
}

pub(crate) struct LockedFile(pub(crate) File);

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

pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap();
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("prepare {}: {error}", path.display()))?;
    file.write_all(data)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|error| format!("write {}: {error}", path.display()))?;
    file.persist(path)
        .map_err(|error| format!("replace {}: {}", path.display(), error.error))?;
    Ok(())
}

pub(crate) fn read_regular(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let open = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path);
    let file = match open {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    const MAX: u64 = 8 << 20;
    if !file
        .metadata()
        .is_ok_and(|info| info.is_file() && info.len() <= MAX)
    {
        return Err(format!("{} must be a bounded regular file", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX {
        return Err(format!("{} exceeds the file size limit", path.display()));
    }
    Ok(Some(bytes))
}

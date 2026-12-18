use super::*;
use crate::gateway::credentials::secrets::base64_bytes;
use std::{
    fs,
    io::{self, Read},
    path::Component,
};

pub(in crate::gateway::projects) const MAX_BYTES: usize = 1 << 20;
pub(in crate::gateway::projects) const MAX_FILES: usize = 512;

#[derive(Clone, Deserialize, Serialize)]
pub(in crate::gateway::projects) struct TreeFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub executable: bool,
    #[serde(with = "base64_bytes")]
    pub data: Vec<u8>,
}

pub(in crate::gateway::projects) fn portable(name: &str) -> bool {
    if name.len() > 512 || name.split('/').count() > 32 {
        return false;
    }
    name.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && part.len() <= 255
            && !part.ends_with([' ', '.'])
            && !part.contains(['<', '>', ':', '"', '\\', '|', '?', '*'])
            && !part.chars().any(|c| c < ' ')
            && !part.eq_ignore_ascii_case(".git")
            && !reserved(
                part.split('.')
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches(' '),
            )
    })
}

fn reserved(base: &str) -> bool {
    let base = base.to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|tail| {
            matches!(
                tail,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

pub(in crate::gateway::projects) fn digest(files: &[TreeFile]) -> String {
    let mut hash = Sha256::new();
    for file in files {
        let kind = if file.executable { 'x' } else { 'f' };
        hash.update(format!("{kind}\0{}\0{}\0", file.path, file.data.len()));
        hash.update(&file.data);
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256-tree-v2:{digest}")
}

pub(in crate::gateway::projects) fn read(
    root: &Path,
    relative: &Path,
    limit: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let file = open(root, relative)?;
    let info = file.metadata()?;
    if !info.is_file() {
        return Err(io::Error::other("artifact changed during inventory"));
    }
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        info.permissions().mode() & 0o111 != 0
    };
    #[cfg(windows)]
    let executable = false;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok((bytes, executable))
}

#[cfg(unix)]
pub(super) fn open(root: &Path, relative: &Path) -> io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, openat};
    let (parent, name) = parent(root, relative, false)?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    Ok(openat(&parent, name, flags, Mode::empty())?.into())
}

#[cfg(unix)]
pub(super) fn parent<'a>(
    root: &Path,
    relative: &'a Path,
    create: bool,
) -> io::Result<(rustix::fd::OwnedFd, &'a std::ffi::OsStr)> {
    use rustix::fs::{Mode, OFlags, fsync, mkdirat, open, openat};
    let shared = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut current = open(root, shared | OFlags::DIRECTORY, Mode::empty())?;
    let mut parts = relative.components().peekable();
    while let Some(Component::Normal(part)) = parts.next() {
        if parts.peek().is_none() {
            return Ok((current, part));
        }
        let flags = shared | OFlags::DIRECTORY;
        current = match openat(&current, part, flags, Mode::empty()) {
            Err(rustix::io::Errno::NOENT) if create => {
                match mkdirat(&current, part, Mode::from_bits_truncate(0o755)) {
                    Ok(()) => fsync(&current)?,
                    Err(rustix::io::Errno::EXIST) => (),
                    Err(e) => return Err(e.into()),
                }
                openat(&current, part, flags, Mode::empty())?
            }
            other => other?,
        };
    }
    Err(io::Error::other("artifact is outside the checkout"))
}

#[cfg(windows)]
fn open(root: &Path, relative: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let options = || {
        let mut options = fs::OpenOptions::new();
        options
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        options
    };
    let checked = |path: &Path| -> io::Result<fs::File> {
        let handle = options().open(path)?;
        if handle.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other(
                "artifact directory changed during inventory",
            ));
        }
        Ok(handle)
    };
    let mut path = root.to_path_buf();
    let mut directories = vec![checked(root)?];
    let mut parts = relative.components().peekable();
    while let Some(Component::Normal(part)) = parts.next() {
        path.push(part);
        let handle = checked(&path)?;
        if parts.peek().is_none() {
            return Ok(handle);
        }
        if !handle.metadata()?.is_dir() {
            break;
        }
        directories.push(handle);
    }
    Err(io::Error::other("artifact is outside the checkout"))
}

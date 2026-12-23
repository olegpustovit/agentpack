use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

#[cfg(windows)]
use crate::platform::staging;
#[cfg(unix)]
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, openat};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

pub(super) fn open(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return openat(CWD, path, input_flags(false), Mode::empty())
        .map(File::from)
        .map_err(Into::into);
    #[cfg(windows)]
    return staging::open(path, false);
}

pub(super) fn directory(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return openat(CWD, path, input_flags(true), Mode::empty())
        .map(File::from)
        .map_err(Into::into);
    #[cfg(windows)]
    return staging::open(path, true);
}

pub(super) fn child(parent: &File, name: &OsStr, directory: bool) -> io::Result<File> {
    #[cfg(unix)]
    return openat(parent, name, input_flags(directory), Mode::empty())
        .map(File::from)
        .map_err(Into::into);
    #[cfg(windows)]
    {
        let file = staging::open_relative(parent, name)?;
        staging::check_regular(&file, directory)?;
        Ok(file)
    }
}

#[cfg(unix)]
fn input_flags(directory: bool) -> OFlags {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    if directory {
        flags | OFlags::DIRECTORY
    } else {
        flags
    }
}

pub(super) enum PackageMember {
    File(File),
    Link(PathBuf),
}

pub(super) fn package_member(parent: &File, name: &OsStr) -> io::Result<PackageMember> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        match openat(parent, name, input_flags(false), Mode::empty()) {
            Ok(file) => Ok(PackageMember::File(File::from(file))),
            Err(rustix::io::Errno::LOOP) => {
                let target = rustix::fs::readlinkat(parent, name, Vec::new())?;
                Ok(PackageMember::Link(
                    Path::new(OsStr::from_bytes(target.as_bytes())).into(),
                ))
            }
            Err(error) => Err(error.into()),
        }
    }
    #[cfg(windows)]
    {
        let file = staging::open_relative(parent, name)?;
        if file.metadata()?.is_symlink() {
            Ok(PackageMember::Link(staging::relative_link(&file)?))
        } else {
            staging::check_regular(&file, false)?;
            Ok(PackageMember::File(file))
        }
    }
}

pub(super) fn package_link(source: &Path, link: &Path, target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = source;
        std::os::unix::fs::symlink(link, target)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if source.symlink_metadata()?.file_type().is_symlink_dir() {
            std::os::windows::fs::symlink_dir(link, target)
        } else {
            std::os::windows::fs::symlink_file(link, target)
        }
    }
}

pub(super) fn executable(path: &Path, meta: &fs::Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok(meta.mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        let _ = meta;
        staging::executable(path)
    }
}

pub(super) fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    return fs::set_permissions(path, fs::Permissions::from_mode(mode));
    #[cfg(windows)]
    return staging::set_executable(path, mode & 0o111 != 0);
}

pub(super) fn create_file(path: &Path, mode: u32, exclusive: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true);
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    #[cfg(unix)]
    options.mode(mode);
    #[cfg(windows)]
    if mode == 0o600 {
        return staging::create_private(path, exclusive);
    }
    options.open(path)
}

pub(super) fn create_private_dir(path: &Path, recursive: bool) -> io::Result<()> {
    #[cfg(unix)]
    return fs::DirBuilder::new()
        .mode(0o700)
        .recursive(recursive)
        .create(path);
    #[cfg(windows)]
    {
        if recursive {
            crate::platform::private_directory(path).map_err(io::Error::other)
        } else {
            crate::platform::create_directory_exclusive(path)
        }
    }
}

pub(super) fn rename_noreplace(source: &Path, target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return rustix::fs::renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE)
        .map_err(Into::into);
    #[cfg(windows)]
    return staging::rename(source, target, false);
}

pub(super) fn rename_replace(source: &Path, target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::rename(source, target);
    #[cfg(windows)]
    return staging::rename(source, target, true);
}

pub(super) fn owner() -> u32 {
    #[cfg(unix)]
    return rustix::process::geteuid().as_raw();
    #[cfg(windows)]
    return 0;
}

pub(super) fn identity(file: &File) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        let info = file.metadata()?;
        Ok((info.dev(), info.ino()))
    }
    #[cfg(windows)]
    return staging::identity(file);
}

pub(super) fn modified(info: &fs::Metadata) -> i64 {
    #[cfg(unix)]
    return info
        .mtime()
        .wrapping_mul(1_000_000_000)
        .wrapping_add(info.mtime_nsec());
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILETIME counts 100 ns ticks since 1601, Go's UnixNano counts from 1970.
        (info.last_write_time() as i64)
            .wrapping_sub(116_444_736_000_000_000)
            .wrapping_mul(100)
    }
}

pub(super) fn permissions(info: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    return info.mode() & 0o7777;
    #[cfg(windows)]
    {
        let mut mode = if info.permissions().readonly() {
            0o444
        } else {
            0o666
        };
        if info.is_dir() {
            mode |= 0o111;
        }
        mode
    }
}

pub(super) fn owned(path: &Path, info: &fs::Metadata, owner: u32) -> bool {
    #[cfg(unix)]
    {
        let _ = path;
        info.uid() == owner && info.mode() & 0o022 == 0
    }
    #[cfg(windows)]
    {
        let _ = owner;
        let directory = info.is_dir();
        staging::open(path, directory)
            .and_then(|file| crate::platform::validate_private(&file, directory))
            .is_ok()
    }
}

pub(super) fn single_link(path: &Path, info: &fs::Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok(info.nlink() == 1)
    }
    #[cfg(windows)]
    {
        let _ = info;
        staging::link_count(&staging::open(path, false)?).map(|links| links == 1)
    }
}

pub(super) fn stage_file_mode(path: &Path, info: &fs::Metadata) -> io::Result<u32> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok(0o644 | info.mode() & 0o111)
    }
    #[cfg(windows)]
    return Ok(if executable(path, info)? {
        0o755
    } else {
        0o644
    });
}

pub(super) fn canonical(path: &Path) -> io::Result<PathBuf> {
    let path = path.canonicalize()?;
    #[cfg(windows)]
    let path = staging::without_verbatim(path);
    Ok(path)
}

pub(super) fn slash(path: &Path) -> std::borrow::Cow<'_, str> {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    if path.contains('\\') {
        return path.replace('\\', "/").into();
    }
    path
}

pub(super) fn private_record(path: &Path, info: &fs::Metadata, owner: u32) -> io::Result<bool> {
    if !info.is_file() || !owned(path, info, owner) || !single_link(path, info)? {
        return Ok(false);
    }
    #[cfg(unix)]
    return Ok(permissions(info) == 0o600);
    #[cfg(windows)]
    return Ok(true);
}

pub(super) fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return File::open(path)?.sync_all();
    #[cfg(windows)]
    {
        // MoveFileExW with WRITE_THROUGH provides the publication barrier on Windows.
        directory(path).map(drop)
    }
}

/// Hands one file or directory of a tree to the disk. On macOS `sync_all` also empties the drive's own cache, 5 ms each time,
/// so a tree does that once, at its root.
pub(super) fn sync_entry(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    return Ok(rustix::fs::fsync(open(path)?)?);
    #[cfg(all(unix, not(target_os = "macos")))]
    return open(path)?.sync_all();
    #[cfg(windows)]
    return staging::open_for_sync(path)?.sync_all();
}

pub(super) fn file_owned(file: &File, info: &fs::Metadata, owner: u32) -> bool {
    #[cfg(unix)]
    {
        let _ = file;
        info.uid() == owner && info.mode() & 0o022 == 0
    }
    #[cfg(windows)]
    {
        let _ = (info, owner);
        crate::platform::validate_private(file, false).is_ok()
    }
}

use super::{fsops, io_error, provenance, rejected, unsupported, validate_cache_key, Error, Package};
#[cfg(target_os = "linux")]
use rustix::fs::{linkat, openat, unlinkat, AtFlags, Mode, OFlags, CWD};
use sha2::{Digest, Sha256};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

pub(super) const RECORD: &str = "launch-sync-default.claude-c857d09d.state";

pub(super) fn lock_metadata(input: Option<&[u8]>) -> Result<super::Lock, Error> {
    let Some(input) = input else {
        return Ok(super::Lock::default());
    };
    let text = std::str::from_utf8(input).map_err(|_| rejected("pack.lock must be UTF-8"))?;
    let value = crate::cli::definition::document::decode_lock(text, Path::new("pack.lock"))?;
    let mut lock: super::Lock =
        serde_json::from_value(value).map_err(|_| rejected("invalid pack.lock metadata"))?;
    for package in &mut lock.packages {
        if crate::pm::valid_digest_with_prefix(&package.content_hash, "sha256-tree-v1:") {
            package.content_hash.clear();
            lock.legacy_content_hashes += 1;
        }
    }
    Ok(lock)
}

pub(super) fn cache_stamp(cache: &Path, packages: &[Package]) -> Result<String, Error> {
    let mut stamp = Sha256::new();
    for package in packages {
        validate_cache_key(package)?;
        let root = cache.join(&package.cache_key);
        let mut metadata = Sha256::new();
        if !root.symlink_metadata().is_ok_and(|info| info.is_dir()) {
            return Err(unsupported(
                "launch state requires verified warm cache entries",
            ));
        }
        tree_metadata(&root, &root, &mut metadata).map_err(|error| io_error(&root, error))?;
        stamp.update(format!(
            "{}\0{}\0{}\0",
            package.cache_key,
            package.content_hash,
            provenance::hex(&metadata.finalize()),
        ));
    }
    Ok(provenance::hex(&stamp.finalize()))
}

pub(super) fn managed_stamp(root: &Path, staged: &str) -> Result<String, Error> {
    let mut stamp = Sha256::new();
    stamp.update(staged);
    #[cfg(unix)]
    tree_metadata(root, root, &mut stamp).map_err(|error| io_error(root, error))?;
    #[cfg(windows)]
    stamp.update(super::digest(&mut super::staging_pm()?, root.as_os_str().as_encoded_bytes())?);
    Ok(provenance::hex(&stamp.finalize()))
}

// Go's filepath.WalkDir sorts siblings and omits directories from the hash.
fn tree_metadata(root: &Path, directory: &Path, hash: &mut Sha256) -> io::Result<()> {
    let mut entries = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_unstable_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let info = entry.metadata()?;
        if info.is_dir() {
            tree_metadata(root, &path, hash)?;
        } else if info.is_file() || info.is_symlink() {
            let relative = path.strip_prefix(root).unwrap();
            #[cfg(unix)]
            hash.update(relative.as_os_str().as_encoded_bytes());
            #[cfg(windows)]
            hash.update(fsops::slash(relative).as_bytes());
            #[cfg(unix)]
            let (mode, inode, changed) = (provenance::go_mode(&info), info.ino(), info.ctime().wrapping_mul(1_000_000_000).wrapping_add(info.ctime_nsec()));
            #[cfg(windows)]
            let (mode, inode, changed) = {
                let mut permissions = fsops::permissions(&info);
                if info.is_file() && fsops::executable(&path, &info)? {
                    permissions |= 0o111;
                }
                (provenance::mode_string(&info, permissions), 0, 0)
            };
            hash.update(format!(
                "\0{}\0{}\0{}\0{}\0{}\0",
                mode, info.len(), fsops::modified(&info), inode, changed,
            ));
        } else {
            return Err(io::Error::other("nonregular cache entry"));
        }
    }
    Ok(())
}

pub(super) fn executable_stamp(path: &Path) -> Result<String, Error> {
    let info = path.metadata().map_err(|error| io_error(path, error))?;
    #[cfg(unix)]
    let executable = fsops::executable(path, &info).map_err(|error| io_error(path, error))?;
    #[cfg(windows)]
    let executable = true;
    let path = path
        .to_str()
        .ok_or_else(|| unsupported("non-UTF-8 launch executable"))?;
    if !info.is_file() || !executable {
        return Err(rejected(
            "launch executable must be a regular executable file",
        ));
    }
    Ok(format!("{path}\0{}\0{}", info.len(), fsops::modified(&info)))
}

pub(super) fn encode(
    staged: &str,
    cache: &str,
    executable: &str,
    root: &Path,
) -> Result<String, Error> {
    encode_digest(&digest(staged, cache, executable), root)
}

pub(super) fn digest(staged: &str, cache: &str, executable: &str) -> String {
    provenance::hex(&Sha256::digest(format!(
        "{staged}\0cache\0{cache}\0binary\0{executable}"
    )))
}

pub(super) fn encode_digest(digest: &str, root: &Path) -> Result<String, Error> {
    #[derive(serde::Serialize)]
    struct LaunchState<'a> {
        digest: &'a str,
        root: &'a str,
    }
    let root = root
        .to_str()
        .ok_or_else(|| unsupported("non-UTF-8 staging generation"))?;
    let json = serde_json::to_string(&LaunchState { digest, root })
        .map_err(|error| rejected(error.to_string()))?;
    Ok(crate::pm::go_json_escapes(&json))
}

#[cfg(target_os = "linux")]
pub(super) fn write(root: &Path, bytes: &[u8]) -> Result<(), Error> {
    let directory = File::open(root).map_err(|error| io_error(root, error))?;
    let path = root.join(RECORD);
    let fail = |error: rustix::io::Errno| io_error(&path, error.into());
    let file = prepare(&directory, &path, bytes)?;
    // Following our fd in procfs avoids requiring CAP_DAC_READ_SEARCH for AT_EMPTY_PATH.
    linkat(
        CWD,
        format!("/proc/self/fd/{}", file.as_raw_fd()),
        &directory,
        RECORD,
        AtFlags::SYMLINK_FOLLOW,
    )
    .map_err(fail)?;
    if let Err(error) = directory.sync_all() {
        unlinkat(&directory, RECORD, AtFlags::empty())
            .map_err(io::Error::from)
            .and_then(|()| directory.sync_all())
            .map_err(|rollback| {
                rejected(format!("sync launch record: {error}; rollback: {rollback}"))
            })?;
        return Err(io_error(root, error));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn prepare(directory: &File, path: &Path, bytes: &[u8]) -> Result<File, Error> {
    let fail = |error: rustix::io::Errno| io_error(path, error.into());
    // An interruption before linkat leaves no name for a partial record.
    let mut file = File::from(
        openat(
            directory,
            ".",
            OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(fail)?,
    );
    rustix::fs::fchmod(&file, Mode::RUSR | Mode::WUSR).map_err(fail)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| io_error(path, error))?;
    Ok(file)
}

#[cfg(target_os = "macos")]
pub(super) fn write(root: &Path, bytes: &[u8]) -> Result<(), Error> {
    let path = root.join(RECORD);
    // An interruption before publication must not expose a partial record inside the generation.
    let parent = root
        .parent()
        .ok_or_else(|| rejected("staging generation has no parent"))?;
    let mut file =
        tempfile::NamedTempFile::new_in(parent).map_err(|error| io_error(parent, error))?;
    file.write_all(bytes)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|error| io_error(&path, error))?;
    file.persist_noclobber(&path)
        .map_err(|error| io_error(&path, error.error))?;
    if let Err(error) = File::open(root).and_then(|directory| directory.sync_all()) {
        fs::remove_file(&path).map_err(|rollback| {
            rejected(format!("sync launch record: {error}; rollback: {rollback}"))
        })?;
        return Err(io_error(root, error));
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn write(root: &Path, bytes: &[u8]) -> Result<(), Error> {
    let path = root.join(RECORD);
    let parent = root.parent().ok_or_else(|| rejected("staging generation has no parent"))?;
    let mut file = crate::platform::staging::private_temp(parent).map_err(|error| io_error(parent, error))?;
    file.write_all(bytes).and_then(|()| file.as_file().sync_all()).map_err(|error| io_error(&path, error))?;
    fsops::rename_noreplace(file.path(), &path).map_err(|error| io_error(&path, error))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn retry_after_exit_before_link() {
        const CHILD: &str = "AP_TEST_LAUNCH_RECORD_DIR";
        if let Some(root) = std::env::var_os(CHILD) {
            let root = Path::new(&root);
            let directory = File::open(root).unwrap();
            let Ok(_file) = prepare(&directory, &root.join(RECORD), b"uncommitted") else {
                panic!("could not prepare the anonymous launch record");
            };
            std::process::exit(86);
        }
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("retry_after_exit_before_link")
            .env(CHILD, root)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(86));
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
        assert!(write(root, b"complete").is_ok());
        assert!(write(root, b"replacement").is_err());
        assert_eq!(fs::read(root.join(RECORD)).unwrap(), b"complete");
    }
}

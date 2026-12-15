use super::{io_error, provenance, rejected, unsupported, validate_cache_key, Error, Package};
use rustix::fs::{linkat, openat, unlinkat, AtFlags, Mode, OFlags, CWD};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::{self, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
};

pub(super) const RECORD: &str = "launch-sync-default.claude-c857d09d.state";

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
            hash.update(
                path.strip_prefix(root)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes(),
            );
            hash.update(format!(
                "\0{}\0{}\0{}\0{}\0{}\0",
                provenance::go_mode(&info),
                info.size(),
                modified(&info),
                info.ino(),
                nanos(info.ctime(), info.ctime_nsec()),
            ));
        } else {
            return Err(io::Error::other("nonregular cache entry"));
        }
    }
    Ok(())
}

fn nanos(seconds: i64, nanoseconds: i64) -> i64 {
    seconds
        .wrapping_mul(1_000_000_000)
        .wrapping_add(nanoseconds)
}

fn modified(info: &Metadata) -> i64 {
    nanos(info.mtime(), info.mtime_nsec())
}

pub(super) fn executable_stamp(path: &Path) -> Result<String, Error> {
    let executable = path.canonicalize().map_err(|error| io_error(path, error))?;
    let path = executable
        .to_str()
        .ok_or_else(|| unsupported("non-UTF-8 launch executable"))?;
    let info = executable
        .symlink_metadata()
        .map_err(|error| io_error(&executable, error))?;
    if !info.is_file() || info.mode() & 0o111 == 0 {
        return Err(rejected(
            "launch executable must be a regular executable file",
        ));
    }
    Ok(format!("{path}\0{}\0{}", info.size(), modified(&info)))
}

pub(super) fn encode(
    staged: &str,
    cache: &str,
    executable: &str,
    root: &Path,
) -> Result<String, Error> {
    #[derive(serde::Serialize)]
    struct LaunchState<'a> {
        digest: String,
        root: &'a str,
    }
    let digest = provenance::hex(&Sha256::digest(format!(
        "{staged}\0cache\0{cache}\0binary\0{executable}"
    )));
    let root = root
        .to_str()
        .ok_or_else(|| unsupported("non-UTF-8 staging generation"))?;
    let json = serde_json::to_string(&LaunchState { digest, root })
        .map_err(|error| rejected(error.to_string()))?;
    Ok(crate::pm::go_json_escapes(&json))
}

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

#[cfg(test)]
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

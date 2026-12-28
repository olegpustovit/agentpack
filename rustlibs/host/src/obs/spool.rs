use super::*;
use std::io::Write;

pub(super) fn files(home: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = vec![];
    let entries = match fs::read_dir(home.join("logs/spool")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(files),
        result => result.map_err(err)?,
    };
    for entry in entries {
        let entry = entry.map_err(err)?;
        if entry.path().extension().is_some_and(|ext| ext == "ndjson")
            && entry.file_type().map_err(err)?.is_file()
        {
            files.push(entry.path())
        }
    }
    files.sort();
    Ok(files)
}
fn trim(home: &Path, reserve: u64) -> Result<fs::File, String> {
    let dir = home.join("logs/spool");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(err)?;
        let metadata = dir.symlink_metadata().map_err(err)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o022 != 0 {
            return Err(format!(
                "fresh state requires a private directory: {}",
                dir.display()
            ));
        }
        if metadata.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("protect {}: {error}", dir.display()))?;
        }
    }
    #[cfg(windows)]
    crate::platform::private_directory(&dir)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(dir.join(".lock")).map_err(err)?;
    lock.lock().map_err(err)?;
    let mut total = reserve;
    let mut segments = vec![];
    for path in files(home)? {
        let info = path.symlink_metadata().map_err(err)?;
        let mut size = info.len();
        if path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(".segment-")
        {
            size = size.max(256 << 10)
        }
        total += size;
        segments.push((info.modified().map_err(err)?, path, size))
    }
    segments.sort();
    for (_, path, size) in segments {
        if total <= 16 << 20 {
            break;
        }
        fs::remove_file(path).map_err(err)?;
        total -= size;
    }
    Ok(lock)
}
pub(crate) fn write(home: &Path, event: Event) -> Result<(), String> {
    if event.proc.is_empty()
        || event.proc.len() > 32
        || !event
            .proc
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("invalid diagnostic process name".into());
    }
    let event = event.sanitized(32768);
    let mut data = serde_json::to_vec(&event).map_err(err)?;
    data.push(b'\n');
    let _lock = trim(home, data.len() as u64)?;
    let mut file = tempfile::Builder::new()
        .prefix(&format!("{}-{}-", event.proc, std::process::id()))
        .suffix(&format!("-{}.ndjson", now().timestamp() / 60))
        .tempfile_in(home.join("logs/spool"))
        .map_err(err)?;
    file.write_all(&data).map_err(err)?;
    file.keep().map_err(err)?;
    Ok(())
}

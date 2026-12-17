use super::*;
use std::io::{BufRead, Read, Write};

pub(super) fn files(home: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = vec![];
    for entry in entries(&home.join("logs/spool"))? {
        if entry.path().extension().is_some_and(|ext| ext == "ndjson")
            && entry.file_type().map_err(err)?.is_file()
        {
            files.push(entry.path())
        }
    }
    files.sort();
    Ok(files)
}
pub(super) fn read(
    path: &Path,
    mut accept: impl FnMut(Event) -> Result<(), String>,
) -> Result<(), String> {
    let file = match fs::File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        r => r.map_err(err)?,
    };
    let mut reader = io::BufReader::new(file);
    let mut line = Vec::new();
    let mut number = 0;
    let name = path.file_name().unwrap().to_string_lossy();
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(32770)
            .read_until(b'\n', &mut line)
            .map_err(err)?;
        if n == 0 {
            break;
        }
        number += 1;
        if line.last() != Some(&b'\n') {
            reader.skip_until(b'\n').map_err(err)?;
            continue;
        }
        if n > 32769 {
            continue;
        }
        if let Ok(mut event) = serde_json::from_slice::<Event>(&line) {
            if event.valid() {
                event.source = Some((name.to_string(), number));
                accept(event.sanitized(32768))?
            }
        }
    }
    Ok(())
}
fn trim(home: &Path, reserve: u64) -> Result<fs::File, String> {
    let dir = home.join("logs/spool");
    private_dir(&dir)?;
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
pub(super) fn ingest(store: &mut Store) -> Result<(), String> {
    let files = {
        if files(&store.home)?.is_empty() {
            return Ok(());
        }
        let _lock = trim(&store.home, 0)?;
        files(&store.home)?
    };
    let cutoff = now().timestamp() / 60 - 2;
    for path in files {
        let minute = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.rsplit_once('-'))
            .and_then(|(_, m)| m.parse::<i64>().ok());
        if !minute.is_some_and(|m| m <= cutoff) {
            continue;
        }
        let mut batch = vec![];
        read(&path, |e| {
            batch.push(e);
            if batch.len() == 256 {
                store.import(std::mem::take(&mut batch))?
            }
            Ok(())
        })?;
        store.import(batch)?;
        if let Err(e) = fs::remove_file(path) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(err(e));
            }
        }
    }
    Ok(())
}

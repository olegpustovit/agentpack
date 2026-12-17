use super::*;
use serde_json::value::RawValue;
use std::{
    fs::File,
    io::{BufRead, BufReader, Seek},
    path::Component,
};
use tempfile::NamedTempFile;

const LIMIT: usize = 1 << 20;
const HISTORY: [&str; 2] = ["sessions", "archived_sessions"];

fn open_index(path: &Path) -> Result<Handle> {
    if !path.symlink_metadata()?.is_file() {
        return Err("invalid Codex index".into());
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::symlink_metadata(sidecar) {
            Ok(m) if m.is_file() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err("invalid Codex index sidecar".into()),
        }
    }
    let mut db = libraries::load_pinned("db")?.allocate()?;
    // DB_OPEN, read/write without CREATE. Codex owns the schema.
    execute(&mut db, 1, &[path.as_os_str().as_encoded_bytes(), &[2]])?;
    execute(
        &mut db,
        DB_EXEC,
        &[b"PRAGMA busy_timeout(5000); PRAGMA trusted_schema=OFF"],
    )?;
    Ok(db)
}
fn native_rollout(root: &Path, path: &Path) -> Option<PathBuf> {
    let file = path.canonicalize().ok()?;
    let name = file.file_name()?.to_str()?;
    if !name.starts_with("rollout-") || !name.ends_with(".jsonl") || !file.is_file() {
        return None;
    }
    HISTORY
        .iter()
        .any(|dir| {
            root.join(dir)
                .canonicalize()
                .is_ok_and(|base| file.starts_with(base))
        })
        .then_some(file)
}
fn indexed(index: &Path, root: &Path, id: &str) -> Result<Option<PathBuf>> {
    let mut db = open_index(index)?;
    let mut recorded = String::new();
    bound_rows(
        &mut db,
        DB_PREPARE,
        b"SELECT rollout_path FROM threads WHERE id=?",
        &[&text_param(id)],
        1,
        |r| {
            recorded = state::db_string(r)?;
            Ok(())
        },
    )?;
    if recorded.is_empty() {
        return Ok(None);
    }
    if let Some(path) = native_rollout(root, Path::new(&recorded)) {
        return Ok(Some(path));
    }
    // The staged generation can disappear while the native file survives.
    let mut parts = Path::new(&recorded).components();
    while let Some(part) = parts.next() {
        if !HISTORY.iter().any(|dir| part.as_os_str() == *dir)
            || !parts.clone().all(|p| matches!(p, Component::Normal(_)))
        {
            continue;
        }
        let dst = root.join(part).join(parts.as_path());
        if let Some(path) = native_rollout(root, &dst) {
            let value = path.to_str().ok_or("invalid rollout path")?;
            if execute(
                &mut db,
                DB_EXEC,
                &[
                    b"UPDATE threads SET rollout_path=? WHERE id=? AND rollout_path=?",
                    &text_param(value),
                    &text_param(id),
                    &text_param(&recorded),
                ],
            )
            .is_err()
            {
                failure("worker.codex_rollout_index", 500, "");
            }
            return Ok(Some(path));
        }
    }
    Ok(None)
}
fn children(path: &Path, dirs: bool) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if path.try_exists()? {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if (dirs && kind.is_dir()) || (!dirs && kind.is_file()) {
                out.push(entry.path());
            }
        }
    }
    out.sort();
    Ok(out)
}
fn find(root: &Path, index: &Path, id: &str) -> Result<Option<PathBuf>> {
    for file in history::indexes(index, "state_")?.into_iter().rev() {
        match indexed(&file, root, id) {
            Ok(Some(path)) => return Ok(Some(path)),
            Err(_) => failure("worker.codex_rollout_index", 500, ""),
            Ok(None) => {}
        }
    }
    let suffix = format!("-{id}.jsonl");
    let mut dirs = Vec::new();
    for year in children(&root.join("sessions"), true)? {
        for month in children(&year, true)? {
            dirs.extend(children(&month, true)?);
        }
    }
    dirs.push(root.join("archived_sessions"));
    for dir in dirs {
        for path in children(&dir, false)? {
            if path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(&suffix)
            {
                if let Some(file) = native_rollout(root, &path) {
                    return Ok(Some(file));
                }
            }
        }
    }
    Ok(None)
}
fn projection(index: &Path, id: &str, size: u64, force: bool) -> Result<bool> {
    let path = index.join("thread_history_1.sqlite");
    if !path.try_exists()? {
        return Ok(false);
    }
    let mut db = open_index(&path)?;
    let key = text_param(id);
    // Closing this dedicated handle rolls back on any error.
    execute(&mut db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
    let mut reset = false;
    bound_rows(
        &mut db,
        DB_PREPARE,
        b"SELECT next_rollout_byte_offset FROM thread_history_projection_state WHERE thread_id=?",
        &[&key],
        1,
        |r| {
            let cursor = take_integer(r)?;
            reset = force || cursor > size as i64;
            Ok(())
        },
    )?;
    if reset {
        for table in [
            "thread_items",
            "thread_realtime_items",
            "thread_turns",
            "thread_history_projection_state",
        ] {
            let sql = format!("DELETE FROM {table} WHERE thread_id=?");
            execute(&mut db, DB_EXEC, &[sql.as_bytes(), &key])?;
        }
    }
    execute(&mut db, DB_EXEC, &[b"COMMIT"])?;
    Ok(reset)
}

fn repair_line(harness: &mut Handle, line: &mut [u8]) -> Result<usize> {
    if line.len() <= LIMIT {
        return Ok(0);
    }
    type Object<'a> = BTreeMap<&'a str, &'a RawValue>;
    let Ok(event) = serde_json::from_slice::<Object>(line) else {
        return Ok(0);
    };
    let Some(payload) = event.get("payload") else {
        return Ok(0);
    };
    let calls = match event.get("type").map(|v| v.get()) {
        Some("\"response_item\"") => vec![*payload],
        Some("\"compacted\"") => {
            let Ok(body) = serde_json::from_str::<Object>(payload.get()) else {
                return Ok(0);
            };
            let Some(items) = body.get("replacement_history") else {
                return Ok(0);
            };
            let Ok(calls) = serde_json::from_str::<Vec<&RawValue>>(items.get()) else {
                return Ok(0);
            };
            calls
        }
        _ => return Ok(0),
    };
    let mut changes = Vec::new();
    for call in calls {
        if call.get().len() <= LIMIT {
            continue;
        }
        let Ok(fields) = serde_json::from_str::<Object>(call.get()) else {
            continue;
        };
        let Some(kind) = fields
            .get("type")
            .and_then(|v| serde_json::from_str::<&str>(v.get()).ok())
        else {
            continue;
        };
        let plan = agent::recipe(harness, 10, &[kind])?;
        let Some(name) = plan[0].strip_prefix('/') else {
            continue;
        };
        let Some(input) = fields
            .get(name)
            .map(|v| v.get())
            .filter(|v| v.len() > LIMIT)
        else {
            continue;
        };
        let Ok(text) = serde_json::from_str::<String>(input) else {
            continue;
        };
        let plan = agent::recipe(harness, 10, &[kind, &text.chars().count().to_string()])?;
        let [tag, message] = plan.as_slice() else {
            continue;
        };
        if tag != "plan" {
            continue;
        }
        let replacement = if name == "arguments" {
            json!({"agentpack_recovery":message}).to_string()
        } else {
            message.clone()
        };
        let offset = input.as_ptr() as usize - line.as_ptr() as usize;
        changes.push((offset, input.len(), serde_json::to_vec(&replacement)?));
    }
    // Forks retain byte offsets into the parent. Replace only the original JSON string.
    for (offset, len, data) in &changes {
        let span = &mut line[*offset..offset + len];
        span[..data.len()].copy_from_slice(data);
        span[data.len()..].fill(b' ');
    }
    Ok(changes.len())
}

struct WriterLocks(Vec<File>);

impl Drop for WriterLocks {
    fn drop(&mut self) {
        // A fork can keep descriptors alive until exec, even on partial acquisition.
        for file in self.0.iter().rev() {
            if file.unlock().is_err() {
                failure("acp.unlock_rollout", 500, "");
            }
        }
    }
}

fn lock_writers(staged: &Path, native: &Path, id: &str) -> Result<WriterLocks> {
    const LOCKS: &str = "thread-writer-locks";
    let name = format!("{id}.lock");
    let mut roots = vec![staged.join(LOCKS), native.join(LOCKS)];
    let temp = std::env::var_os("AGENTPACK_STAGING_ROOT")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let base = PathBuf::from("/var/tmp");
            if base.is_dir() {
                base
            } else {
                std::env::temp_dir()
            }
        });
    let mut modes = Vec::new();
    for project in children(&temp.join("ap-c"), true)? {
        modes.extend(children(&project, true)?);
    }
    if let Some(base) = staged
        .parent()
        .and_then(Path::parent)
        .filter(|p| p.file_name() == Some(OsStr::new("a")))
    {
        modes.extend(children(base, true)?);
    }
    for mode in modes {
        for path in children(&mode, true)? {
            let root = path.join(LOCKS);
            if path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("g-")
                && root.join(&name).try_exists()?
            {
                roots.push(root);
            }
        }
    }
    for root in &mut roots {
        fs::create_dir_all(&*root)?;
        *root = root.canonicalize()?;
    }
    roots.sort();
    roots.dedup();
    let mut held = WriterLocks(Vec::new());
    for root in roots {
        let coordination =
            crate::gateway::lifecycle::open_lock(&root.join(".coordination.lock"), true)?;
        coordination.try_lock_shared()?;
        held.0.push(coordination);
        let writer = crate::gateway::lifecycle::open_lock(&root.join(&name), true)?;
        writer.try_lock()?;
        held.0.push(writer);
    }
    Ok(held)
}

fn publish(file: NamedTempFile, target: &Path, replace: bool) -> Result<()> {
    file.as_file().sync_all()?;
    #[cfg(unix)]
    {
        if replace {
            file.persist(target)?;
        } else {
            file.persist_noclobber(target)?;
        }
        File::open(target.parent().unwrap())?.sync_all()?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };
        let source = file.into_temp_path();
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let flags = MOVEFILE_WRITE_THROUGH
            | if replace {
                MOVEFILE_REPLACE_EXISTING
            } else {
                0
            };
        if unsafe { MoveFileExW(wide(&source).as_ptr(), wide(target).as_ptr(), flags) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

pub(super) fn repair(
    harness: &mut Handle,
    native: &Path,
    staged: &Path,
    index: &Path,
    id: &str,
) -> Result<Option<String>> {
    if id.len() != 36
        || !id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return Ok(None);
    }
    let path = match find(native, index, id) {
        Ok(Some(path)) => path,
        Ok(None) => return Ok(None),
        Err(_) => {
            failure("worker.codex_rollout_index", 500, "");
            return Ok(None);
        }
    };
    let mut source = File::open(&path)?;
    let info = source.metadata()?;
    let dir = path.parent().unwrap();
    let mut pending = None;
    let mut count = 0;
    if info.len() > LIMIT as u64 {
        let mut reader = BufReader::with_capacity(64 << 10, (&source).take(info.len()));
        let mut line = Vec::new();
        let mut offset = 0;
        while reader.read_until(b'\n', &mut line)? != 0 {
            count += repair_line(harness, &mut line)?;
            if count != 0 && pending.is_none() {
                let mut out = NamedTempFile::new_in(dir)?;
                let mut prefix = File::open(&path)?.take(offset);
                if io::copy(&mut prefix, &mut out)? != offset {
                    return Err("truncated rollout".into());
                }
                pending = Some(out);
            }
            if let Some(out) = pending.as_mut() {
                out.write_all(&line)?;
            }
            offset += line.len() as u64;
            line.clear();
        }
        if offset != info.len() {
            return Err("truncated rollout".into());
        }
    }
    let Some(replacement) = pending else {
        return Ok(projection(index,id,info.len(),false)?.then(||"Agentpack cleared a stale history index for this thread. Codex will rebuild it from the rollout.".to_owned()));
    };
    let _locks = lock_writers(staged, native, id)?;
    let current = File::open(&path)?;
    let meta = current.metadata()?;
    if history::identity(&source)? != history::identity(&current)?
        || !path.symlink_metadata()?.is_file()
        || meta.len() != info.len()
        || meta.modified()? != info.modified()?
    {
        return Err("rollout changed during repair".into());
    }
    drop(current);
    let mut original = NamedTempFile::new_in(dir)?;
    source.rewind()?;
    if io::copy(&mut source, &mut original)? != info.len() {
        return Err("rollout changed during backup".into());
    }
    drop(source);
    let name = format!(
        "{}.bak-oversized-call-{}.jsonl-backup",
        path.file_name().unwrap().to_string_lossy(),
        token()?
    );
    publish(original, &dir.join(&name), false)?;
    projection(index, id, info.len(), true)?;
    publish(replacement, &path, true)?;
    Ok(Some(format!("Agentpack replaced {count} oversized tool inputs in Codex history and saved the original rollout as {name}. Check the original tool results before retrying any changes.")))
}

#[test]
fn enforce_native_root_and_writer_lock() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let file = root.join("sessions/rollout-id.jsonl");
    fs::create_dir(root.join("sessions"))?;
    fs::write(&file, b"ok")?;
    assert!(native_rollout(root, &file).is_some());
    let outside = root.join("rollout-id.jsonl");
    fs::rename(&file, &outside)?;
    assert!(native_rollout(root, &outside).is_none());
    let held = lock_writers(root, root, "id")?;
    assert!(lock_writers(root, root, "id").is_err());
    let inherited = held
        .0
        .iter()
        .map(File::try_clone)
        .collect::<io::Result<Vec<_>>>()?;
    drop(held);
    lock_writers(root, root, "id")?;
    let coordination = crate::gateway::lifecycle::open_lock(
        &root.join("thread-writer-locks/.coordination.lock"),
        false,
    )?;
    coordination.try_lock()?;
    drop(inherited);
    Ok(())
}

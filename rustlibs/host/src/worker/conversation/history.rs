use super::*;
use std::sync::mpsc::{self, Receiver, SyncSender};

// A staged home can be discarded. Native conversations and writer locks cannot.
pub(super) fn link(staged: &Path, native: &Path, codex: bool) -> Result<()> {
    if !staged.is_absolute() || !native.is_absolute() {
        return Err("invalid history directory".into());
    }
    fs::create_dir_all(staged)?;
    fs::create_dir_all(native)?;
    if staged.canonicalize()? == native.canonicalize()? {
        return Ok(());
    }
    let mut names = vec!["sessions"];
    if codex {
        names.extend(["archived_sessions", "thread-writer-locks", "history.jsonl"]);
    }
    for name in names {
        let source = native.join(name);
        let dest = staged.join(name);
        let file = name == "history.jsonl";
        if file {
            crate::gateway::lifecycle::open_lock(&source, true)?;
        } else {
            fs::create_dir_all(&source)?;
        }
        if !dest.try_exists()? {
            if file {
                fs::hard_link(&source, &dest)?;
            } else {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&source, &dest)?;
                #[cfg(windows)]
                std::os::windows::fs::symlink_dir(&source, &dest)?;
            }
        }
        if source.canonicalize()? != dest.canonicalize()? {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let a = source.metadata()?;
                let b = dest.metadata()?;
                if a.dev() == b.dev() && a.ino() == b.ino() {
                    continue;
                }
            }
            #[cfg(windows)]
            if file && same_file(&source, &dest)? {
                continue;
            }
            return Err("staged history points outside native state".into());
        }
    }
    Ok(())
}
#[cfg(windows)]
fn same_file(a: &Path, b: &Path) -> Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let identity = |path: &Path| -> io::Result<_> {
        let f = fs::File::open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    };
    Ok(identity(a)? == identity(b)?)
}

fn indexes(root: &Path, prefix: &str) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if root.try_exists()? {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension() == Some(OsStr::new("sqlite"))
                && entry.file_name().to_string_lossy().starts_with(prefix)
                && entry.file_type()?.is_file()
            {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

pub(super) struct Retry {
    answer: Receiver<Value>,
    _stop: SyncSender<()>,
}
impl Retry {
    pub fn start(
        index: PathBuf,
        session: String,
        attempt: u32,
        limit: u32,
        mut status: Value,
    ) -> Self {
        let (stop, done) = mpsc::sync_channel(1);
        let (tx, answer) = mpsc::sync_channel(1);
        let seen = now() / 1_000_000_000;
        thread::spawn(move || {
            let task = || -> Result<()> {
                let paths = indexes(&index, "logs_")?;
                if paths.is_empty() || session.is_empty() {
                    return Ok(());
                }
                let library = libraries::load_pinned("db")?;
                let started = Instant::now();
                loop {
                    for path in &paths {
                        let mut db = state::open_plain_read_only(&library, path)?;
                        execute(&mut db, DB_EXEC, &[b"PRAGMA busy_timeout(1000)"])?;
                        let mut retry_at = None;
                        bound_rows(
                            &mut db,
                            DB_PREPARE,
                            br#"SELECT ts,ts_nanos,feedback_log_body FROM logs
                           WHERE thread_id=? AND target='codex_core::responses_retry' AND ts>=?
                           ORDER BY ts DESC,ts_nanos DESC,id DESC LIMIT 5"#,
                            &[&text_param(&session), &integer(seen - 60)],
                            3,
                            |row| {
                                let seconds = take_integer(row)?;
                                let nanos = take_integer(row)?;
                                let line = state::db_string(row)?;
                                if let Some(wait) = retry_wait(&line, attempt, limit) {
                                    retry_at.get_or_insert(
                                        seconds
                                            .saturating_mul(1000)
                                            .saturating_add((nanos + wait) / 1_000_000),
                                    );
                                }
                                Ok(())
                            },
                        )?;
                        if let Some(at) = retry_at {
                            status["retryAt"] = json!(at);
                            let _ = tx.send(status);
                            return Ok(());
                        }
                    }
                    if started.elapsed() >= Duration::from_secs(30)
                        || !matches!(
                            done.recv_timeout(Duration::from_millis(500)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        )
                    {
                        return Ok(());
                    }
                }
            };
            if task().is_err() {
                failure("worker.codex_retry_log", 500, "");
            }
        });
        Self {
            answer,
            _stop: stop,
        }
    }
    pub fn poll(&self) -> Option<Value> {
        self.answer.try_recv().ok()
    }
}
fn retry_wait(line: &str, attempt: u32, limit: u32) -> Option<i64> {
    let (_, suffix) =
        line.split_once(&format!("retrying sampling request ({attempt}/{limit} in "))?;
    let (interval, _) = suffix.split_once(')')?;
    for (unit, factor) in [("ms", 1e6), ("µs", 1e3), ("ns", 1.0), ("s", 1e9)] {
        if let Some(number) = interval.strip_suffix(unit) {
            let wait = number.parse::<f64>().ok()? * factor;
            return (0.0..=i64::MAX as f64)
                .contains(&wait)
                .then_some(wait.round() as i64);
        }
    }
    None
}
#[test]
fn codex_retry_durations() {
    for (text, wait) in [
        ("338.995500931s", 338995500931),
        ("193ms", 193000000),
        ("1.5µs", 1500),
    ] {
        let line = format!("retrying sampling request (2/5 in {text})");
        assert_eq!(retry_wait(&line, 2, 5), Some(wait));
        assert_eq!(retry_wait(&line, 1, 5), None);
    }
}
#[test]
fn native_history_links() -> Result<()> {
    let root = tempfile::tempdir()?;
    let staged = root.path().join("stage");
    let native = root.path().join("native");
    link(&staged, &native, true)?;
    link(&staged, &native, true)?;
    fs::write(staged.join("history.jsonl"), b"x")?;
    assert_eq!(fs::read(native.join("history.jsonl"))?, b"x");
    fs::write(native.join("sessions/marker"), b"y")?;
    assert_eq!(fs::read(staged.join("sessions/marker"))?, b"y");
    Ok(())
}

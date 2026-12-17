use super::*;
use std::{
    io,
    path::{Component, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

const PATH_ERROR: Failure = (400, "folder path must be absolute");
const UNKNOWN_FOLDER: Failure = (400, "choose a recent folder from this node");
const READ_ERROR: Failure = (500, "Couldn't read folders.");
const TIMEOUT: Failure = (504, "Folder read timed out.");
const READ_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_BYTES: usize = 512 << 10;
const MAX_PATHS: usize = 2000;

#[derive(Default, Serialize)]
struct TrackedFiles {
    files: Vec<String>,
    truncated: bool,
}

pub(in crate::gateway) fn tracked_files(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let result = (|| {
        let raw = call.arg("directory").unwrap_or_default();
        let path = Path::new(raw);
        if !path.is_absolute()
            || raw.contains('\0')
            || path.components().any(|part| part == Component::ParentDir)
        {
            return Err(PATH_ERROR);
        }
        let directory: PathBuf = path.components().collect();
        let can_browse = call.caller == Caller::Browser
            || call
                .peer
                .as_ref()
                .is_some_and(|peer| peer.browser && !peer.email.is_empty());
        if if can_browse {
            !directory.is_dir()
        } else {
            !recent_directory(g.db, &directory)?
        } {
            return Err(UNKNOWN_FOLDER);
        }
        json(list(&directory)?)
    })();
    if let Err((_, message)) = result {
        record_failure(g, message);
    }
    result
}

fn list(directory: &Path) -> Result<TrackedFiles, Failure> {
    let mut child = match Command::new("git")
        .current_dir(directory)
        .args([
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "-z",
            "--cached",
            "--",
            ".",
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_PREFIX")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(TrackedFiles::default()),
        Err(_) => return Err(READ_ERROR),
    };
    let out = child.stdout.take().unwrap();
    let (send, receive) = mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("gateway.project_files".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let result = out
                .take((MAX_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .map(|_| bytes);
            let _ = send.send(result);
        })
        .is_err()
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(READ_ERROR);
    }
    let bytes = match receive.recv_timeout(READ_TIMEOUT) {
        Ok(Ok(bytes)) => bytes,
        result => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if matches!(result, Err(mpsc::RecvTimeoutError::Timeout)) {
                TIMEOUT
            } else {
                READ_ERROR
            });
        }
    };
    let mut result = TrackedFiles {
        truncated: bytes.len() > MAX_BYTES,
        ..Default::default()
    };
    if result.truncated {
        let _ = child.kill();
    }
    let deadline = std::time::Instant::now() + READ_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().map_err(|_| READ_ERROR)? {
            if !result.truncated && !status.success() {
                return Ok(result);
            }
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TIMEOUT);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let bytes = if result.truncated {
        let len = bytes[..MAX_BYTES]
            .iter()
            .rposition(|b| *b == 0)
            .map_or(0, |i| i + 1);
        &bytes[..len]
    } else {
        &bytes[..]
    };
    for raw in bytes.split(|byte| *byte == 0) {
        let Ok(name) = std::str::from_utf8(raw) else {
            continue;
        };
        if name.contains('\\')
            || name.chars().any(char::is_control)
            || name.split('/').any(|p| matches!(p, "" | "." | ".."))
            || result.files.last().is_some_and(|last| last == name)
        {
            continue;
        }
        if result.files.len() == MAX_PATHS {
            result.truncated = true;
            break;
        }
        result.files.push(name.to_owned());
    }
    Ok(result)
}

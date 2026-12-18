use super::*;
use std::{
    env, fs,
    io::{Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::SystemTime,
};

pub(super) const OS: &str = if cfg!(target_os = "macos") {
    "darwin"
} else {
    env::consts::OS
};
pub(in crate::gateway) const AGENTS: [(&str, &str, &str); 7] = [
    ("claude", "CLAUDE_CODE_PATH", "claude"),
    ("cursor", "CURSOR_AGENT_PATH", "cursor-agent"),
    ("codex", "CODEX_PATH", "codex"),
    ("opencode", "OPENCODE_PATH", "opencode"),
    ("grok", "GROK_PATH", "grok"),
    ("agy", "AGY_PATH", "agy"),
    ("omp", "OMP_PATH", "omp"),
];

#[cfg(unix)]
fn resources(home: &Path, result: &mut Value) {
    let Ok(path) = std::ffi::CString::new(home.as_os_str().as_encoded_bytes()) else {
        return;
    };
    // statvfs and sysconf return the available blocks and physical pages on both Unix targets.
    unsafe {
        let pages = libc::sysconf(libc::_SC_PHYS_PAGES);
        let size = libc::sysconf(libc::_SC_PAGESIZE);
        if pages > 0 && size > 0 {
            result["memory"] = json!(pages as u64 * size as u64)
        }
        let mut disk: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut disk) == 0 {
            result["disk_free"] = json!(disk.f_bavail as u64 * disk.f_frsize as u64);
            result["disk_total"] = json!(disk.f_blocks as u64 * disk.f_frsize as u64);
        }
    }
}
#[cfg(windows)]
fn resources(home: &Path, result: &mut Value) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
    };
    let path = home
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    unsafe {
        let mut memory: MEMORYSTATUSEX = std::mem::zeroed();
        memory.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut memory) != 0 {
            result["memory"] = json!(memory.ullTotalPhys)
        }
        let (mut free, mut total) = (0, 0);
        if GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) != 0 {
            result["disk_free"] = json!(free);
            result["disk_total"] = json!(total);
        }
    }
}
#[cfg(target_os = "macos")]
fn safe(path: &Path, links: u8) -> bool {
    if links > 40 {
        return false;
    }
    let mut current = PathBuf::new();
    let mut parts = path.components();
    while let Some(part) = parts.next() {
        if part == std::path::Component::ParentDir {
            current.pop();
            continue;
        }
        let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "volumes"
                | "network"
                | "desktop"
                | "documents"
                | "downloads"
                | "pictures"
                | "movies"
                | "music"
                | "mobile documents"
                | "cloudstorage"
                | "containers"
                | "group containers"
                | "mail"
                | "messages"
                | "safari"
                | "calendars"
                | "reminders"
                | "addressbook"
                | "photos"
        ) || name.ends_with("library") && name.contains('.')
        {
            return false;
        }
        current.push(part);
        if let Ok(link) = fs::read_link(&current) {
            current.pop();
            return safe(&current.join(link).join(parts.as_path()), links + 1);
        }
    }
    true
}
pub(in crate::gateway) fn executable(key: &str, default: &str) -> Option<(PathBuf, fs::Metadata)> {
    let command = env::var(key)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default.into());
    let candidates = env::var_os("PATH").unwrap_or_default();
    for dir in env::split_paths(&candidates)
        .filter(|p| p.is_absolute())
        .chain([PathBuf::new()])
    {
        let path = dir.join(command.trim());
        if !path.is_absolute() {
            continue;
        }
        #[cfg(target_os = "macos")]
        if !safe(&path, 0) {
            continue;
        }
        #[cfg(windows)]
        let path = if path.extension().is_none() {
            path.with_extension("exe")
        } else {
            path
        };
        if let Ok(meta) = fs::metadata(&path) {
            #[cfg(unix)]
            if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 == 0 {
                continue;
            }
            if meta.is_file() {
                return Some((path, meta));
            }
        }
    }
    None
}
fn probe(path: &Path) -> Option<String> {
    let mut out = tempfile::tempfile().ok()?;
    let mut child = entrypoint::command(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(out.try_clone().ok()?)
        .stderr(out.try_clone().ok()?)
        .spawn()
        .ok()?;
    let start = Instant::now();
    while !matches!(child.try_wait(), Ok(Some(_))) {
        if start.elapsed() >= Duration::from_secs(3) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    out.seek(SeekFrom::Start(0)).ok()?;
    let mut bytes = vec![];
    out.take(4096).read_to_end(&mut bytes).ok()?;
    static VERSION: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)?").unwrap()
    });
    VERSION
        .find(&String::from_utf8_lossy(&bytes))
        .map(|m| m.as_str().to_owned())
}
struct Cached {
    size: u64,
    modified: SystemTime,
    version: Option<String>,
}
static VERSIONS: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);
fn agent((name, key, binary): (&str, &str, &str), fresh: bool) -> Value {
    let mut result = json!({"harness":name,"installed":false});
    let Some((path, meta)) = executable(key, binary) else {
        return result;
    };
    result["installed"] = true.into();
    let size = meta.len();
    let modified = meta.modified().unwrap_or(UNIX_EPOCH);
    let cached = VERSIONS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|c| c.get(&path))
        .filter(|c| c.size == size && c.modified == modified)
        .map(|c| c.version.clone());
    let version = cached.unwrap_or_else(|| {
        if !fresh {
            return None;
        }
        let version = probe(&path);
        VERSIONS
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(
                path,
                Cached {
                    size,
                    modified,
                    version: version.clone(),
                },
            );
        version
    });
    if let Some(v) = version {
        result["version"] = json!(v)
    }
    result
}
pub(in crate::gateway) fn machine(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let arch = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        v => v,
    };
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let mut result = json!({"version":crate::VERSION,"os":OS,"arch":arch,"cores":cores});
    resources(g.archive.home, &mut result);
    let fresh = !cfg!(target_os = "macos") || call.arg("fresh") == Some("1");
    result["agents"] = std::thread::scope(|s| {
        let tasks = AGENTS.map(|spec| s.spawn(move || agent(spec, fresh)));
        json!(tasks.map(|task| task.join().unwrap()))
    });
    Ok(json_reply(result))
}

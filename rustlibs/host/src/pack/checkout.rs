pub use super::command::Probe;
use super::{command::run, private_dir};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex},
};

pub fn git(directory: &Path, args: &[&str]) -> Option<String> {
    git_index(directory, args, None)
}

pub fn git_index(directory: &Path, args: &[&str], index: Option<&Path>) -> Option<String> {
    git_run(directory, args, index, std::process::Stdio::null())
}

pub fn git_run(
    directory: &Path,
    args: &[&str],
    index: Option<&Path>,
    stdin: std::process::Stdio,
) -> Option<String> {
    let output = git_probe(directory, args, index, stdin)?;
    String::from_utf8(output.success().ok()?.to_vec()).ok()
}

pub fn git_probe(
    directory: &Path,
    args: &[&str],
    index: Option<&Path>,
    stdin: std::process::Stdio,
) -> Option<Probe> {
    let mut command = Command::new("git");
    command
        .current_dir(directory)
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_PREFIX",
    ] {
        command.env_remove(key);
    }
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    run(&mut command, 2, stdin).ok()
}

pub struct Worktree<'a> {
    pub path: &'a Path,
    pub branch: &'a str,
    pub available: bool,
}

pub fn worktrees(output: &str) -> impl Iterator<Item = Worktree<'_>> {
    output.split("\0\0").filter_map(|block| {
        let mut lines = block.split('\0');
        let path = Path::new(lines.next()?.strip_prefix("worktree ")?);
        let mut branch = "";
        let mut available = path.is_absolute();
        for line in lines {
            if let Some(name) = line.strip_prefix("branch refs/heads/") {
                branch = name;
            }
            available &= line != "bare" && !line.starts_with("prunable");
        }
        Some(Worktree {
            path,
            branch,
            available,
        })
    })
}

pub fn definition(directory: &Path) -> (Option<&Path>, Option<&Path>) {
    let mut pack = None;
    for parent in directory.ancestors() {
        if pack.is_none()
            && ["agentpack.toml", "pack.lock"].into_iter().any(|name| {
                parent
                    .join(name)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file())
            })
        {
            pack = Some(parent);
        }
        if parent.join(".git").symlink_metadata().is_ok() {
            return (Some(parent), pack);
        }
    }
    (None, pack)
}

pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    let real = path.canonicalize()?;
    #[cfg(windows)]
    {
        let value = real.to_string_lossy();
        if let Some(path) = value.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{path}")));
        }
        if let Some(path) = value.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(path));
        }
    }
    Ok(real)
}

fn ssh_hostname(host: &str) -> String {
    static HOSTS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);
    fn valid(host: &str) -> bool {
        host.as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    }
    if !valid(host) {
        return host.to_owned();
    }
    if let Some(resolved) = HOSTS.lock().unwrap().get(host) {
        return resolved.clone();
    }
    let detected = (|| {
        let output = super::command::probe(Command::new("ssh").args(["-G", "--", host]), 2).ok()?;
        let text = std::str::from_utf8(output.success().ok()?).ok()?;
        text.lines()
            .find_map(|line| line.strip_prefix("hostname "))
            .map(str::trim)
            .filter(|name| valid(name))
            .map(str::to_owned)
    })();
    let resolved = detected.unwrap_or_else(|| host.to_owned());
    HOSTS
        .lock()
        .unwrap()
        .insert(host.to_owned(), resolved.clone());
    resolved
}

pub fn normalize_origin(raw: &str, resolve_ssh: bool) -> Option<String> {
    let raw = raw.trim();
    let url = url::Url::parse(raw).ok();
    let (host, path, ssh) = match url.as_ref().and_then(|u| {
        u.host_str()
            .map(|host| (host, u.path(), u.scheme() == "ssh"))
    }) {
        Some(value) => value,
        None if !raw.contains("://") && !Path::new(raw).is_absolute() => {
            let (host, path) = raw.split_once(':')?;
            let host = host.rsplit('@').next()?;
            if host.len() < 2 || host.contains('/') || path.starts_with(':') {
                return None;
            }
            (host, path, true)
        }
        _ => return None,
    };
    let path = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    let path = path.trim_matches('/');
    if path.is_empty() || host == "" || url.as_ref().is_some_and(|u| u.scheme() == "file") {
        return None;
    }
    let host = if ssh && resolve_ssh {
        ssh_hostname(host)
    } else {
        host.to_owned()
    }
    .to_ascii_lowercase();
    let host = if host == "ssh.github.com" {
        "github.com"
    } else {
        &host
    };
    let path = if host == "github.com" {
        path.to_lowercase()
    } else {
        path.to_owned()
    };
    let path = path.strip_suffix(".git").unwrap_or(&path).to_lowercase();
    Some(format!("{host}/{path}"))
}

pub fn common_dir(directory: &Path) -> Option<PathBuf> {
    let path = git(
        directory,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let path = Path::new(path.trim());
    path.is_absolute().then(|| canonical(path).ok()).flatten()
}

pub fn origin_key(home: &Path, raw: &str) -> Option<String> {
    normalize_origin(raw, true).map(|origin| canonical_origin(home, origin))
}

/// GitHub renames are read from the package index. Checkout matching never contacts GitHub.
pub fn canonical_origin(home: &Path, origin: String) -> String {
    cached_origin(home, origin).0
}

pub fn cached_origin(home: &Path, origin: String) -> (String, i64) {
    use crate::{cli::definition::github::valid_repo_part, libraries, state};

    let valid = |name: &str| {
        name.split_once('/')
            .is_some_and(|(owner, repo)| valid_repo_part(owner) && valid_repo_part(repo))
    };
    let Some(name) = origin
        .strip_prefix("github.com/")
        .filter(|name| valid(name))
    else {
        return (origin, 0);
    };
    let lookup = (|| {
        let path = home.join("cache/index.db");
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let library = libraries::load_pinned("db").ok()?;
        let mut db = state::open_plain_read_only(&library, &path).ok()?;
        let key = state::text_param(&name.replacen('/', "\0", 1));
        let mut alias = None;
        state::bound_rows(
            &mut db,
            state::DB_PREPARE,
            b"SELECT json_array(coalesce(json_extract(CAST(body AS TEXT),'$.name'),''),coalesce(json_extract(CAST(body AS TEXT),'$.checked_at_unix'),0)) FROM github_metadata WHERE bucket=CAST('github_repo_name' AS BLOB) AND key=CAST(? AS BLOB)",
            &[&key],
            1,
            |row| {
                alias = Some(serde_json::from_str::<(String, i64)>(&state::db_string(row)?)
                    .map_err(|_| "invalid GitHub alias")?);
                Ok(())
            },
        ).ok()?;
        alias
    })();
    let (alias, checked) = lookup.unwrap_or_default();
    let alias = alias.to_ascii_lowercase();
    let origin = if valid(&alias) {
        format!("github.com/{alias}")
    } else {
        origin
    };
    (origin, checked)
}

pub fn raw_origin(directory: &Path) -> Option<String> {
    normalize_origin(&git(directory, &["remote", "get-url", "origin"])?, true)
}

pub use crate::cli::definition::state_dir;

pub fn folded_root(home: &Path, key: &str) -> PathBuf {
    let slug: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug: String = slug.trim_matches('-').chars().take(60).collect();
    let digest = Sha256::digest(key);
    let id: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    home.join("environments").join(format!("pack-{slug}-{id}"))
}

pub fn journal_path(home: &Path, directory: &Path) -> PathBuf {
    home.join("registry")
        .join("transactions")
        .join(state_dir(home, directory).file_name().unwrap())
        .with_extension("json")
}

pub fn mutation_lock(home: &Path, directory: &Path) -> io::Result<fs::File> {
    lock_definition(home, directory, false)
}

pub fn lock_definition(home: &Path, directory: &Path, recover_pack: bool) -> io::Result<fs::File> {
    let state = state_dir(home, directory);
    private_dir(&state).map_err(io::Error::other)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let lock = options.open(state.join("mutation.lock"))?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::other("invalid project mutation lock"));
    }
    lock.try_lock().map_err(io::Error::from)?;
    // shortcut: the pack recovery owner must finish an interrupted pack write before app edits.
    let restore = journal_path(home, directory);
    let restore = (!recover_pack).then_some(restore);
    for path in restore.into_iter().chain([
        state.join("staging-default.publish"),
        state.join("staging-definition.publish"),
    ]) {
        if !path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Err(io::Error::other("project mutation needs recovery"));
        }
    }
    Ok(lock)
}

pub fn metadata(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let info = path.symlink_metadata()?;
    if !info.is_file() || info.len() > max {
        return Err(io::Error::other("invalid project file"));
    }
    let mut open = fs::OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = open.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("project file changed"));
    }
    let mut data = Vec::new();
    file.take(max + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max {
        return Err(io::Error::other("project file is too large"));
    }
    Ok(data)
}
#[cfg(unix)]
pub fn folder_identity(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = path.metadata().ok()?;
    meta.is_dir().then(|| format!("{:x}", meta.ino()))
}

#[cfg(windows)]
pub fn folder_identity(path: &Path) -> Option<String> {
    use std::{
        fs::OpenOptions,
        mem::MaybeUninit,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    };
    let dir = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let mut info = MaybeUninit::uninit();
    if unsafe { GetFileInformationByHandle(dir.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    (info.dwFileAttributes & 0x10 != 0).then(|| {
        format!(
            "{:x}:{:x}:{:x}",
            info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        )
    })
}

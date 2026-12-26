use super::{
    command::{Probe, run},
    *,
};
use crate::state;
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::PathBuf,
    process::Command,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

pub(super) fn git(directory: &Path, args: &[&str]) -> Option<String> {
    git_index(directory, args, None)
}

pub(super) fn git_index(directory: &Path, args: &[&str], index: Option<&Path>) -> Option<String> {
    git_run(directory, args, index, std::process::Stdio::null())
}

pub(super) fn git_run(
    directory: &Path,
    args: &[&str],
    index: Option<&Path>,
    stdin: std::process::Stdio,
) -> Option<String> {
    let output = git_probe(directory, args, index, stdin)?;
    String::from_utf8(output.success().ok()?.to_vec()).ok()
}

pub(super) fn git_probe(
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

pub(super) struct Worktree<'a> {
    pub path: &'a Path,
    pub branch: &'a str,
    pub available: bool,
}

pub(super) fn worktrees(output: &str) -> impl Iterator<Item = Worktree<'_>> {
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

pub(super) fn recognized(db: &mut Handle, directory: &Path) -> Result<bool, Failure> {
    if !directory.join(".git").exists() { return Ok(false); }
    let Some(common) = common_dir(directory) else { return Ok(false); };
    let Some(entries) = git(directory, &["worktree", "list", "--porcelain", "-z"]) else { return Ok(false); };
    let resolved = canonical(directory).ok();
    if !worktrees(&entries).any(|entry| entry.available && (entry.path == directory || Some(entry.path) == resolved.as_deref())) {
        return Ok(false);
    }
    let mut recent = Vec::new();
    bound_rows(db, DB_PREPARE, b"SELECT DISTINCT directory FROM (SELECT directory FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND hidden=0 AND transport<>'shell' AND directory<>'' ORDER BY last_used DESC LIMIT 100)", &[], 1, |row| {
        recent.push(PathBuf::from(db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    for path in recent {
        if !super::protected::background_read_blocked(&path) && recent_directory(db, &path)? && common_dir(&path) == Some(common.clone()) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(in crate::gateway) fn definition(directory: &Path) -> (Option<&Path>, Option<&Path>) {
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

pub(crate) fn canonical(path: &Path) -> io::Result<PathBuf> {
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
        host.as_bytes().first().is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            && host.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    }
    if !valid(host) {
        return host.to_owned();
    }
    if let Some(resolved) = HOSTS.lock().unwrap().get(host) {
        return resolved.clone();
    }
    let detected = (|| {
        let ssh = worktrees::git::which("ssh")?;
        let output = super::command::probe(Command::new(ssh).args(["-G", "--", host]), 2).ok()?;
        let text = std::str::from_utf8(output.success().ok()?).ok()?;
        text.lines().find_map(|line| line.strip_prefix("hostname "))
            .map(str::trim).filter(|name| valid(name)).map(str::to_owned)
    })();
    let resolved = detected.unwrap_or_else(|| host.to_owned());
    HOSTS.lock().unwrap().insert(host.to_owned(), resolved.clone());
    resolved
}

fn normalize_origin(raw: &str, resolve_ssh: bool) -> Option<String> {
    let raw = raw.trim();
    let url = url::Url::parse(raw).ok();
    let (host, path, ssh) = match url
        .as_ref()
        .and_then(|u| u.host_str().map(|host| (host, u.path(), u.scheme() == "ssh")))
    {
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
    let host = if ssh && resolve_ssh { ssh_hostname(host) } else { host.to_owned() }.to_ascii_lowercase();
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

pub(super) fn common_dir(directory: &Path) -> Option<PathBuf> {
    let path = git(
        directory,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let path = Path::new(path.trim());
    path.is_absolute().then(|| canonical(path).ok()).flatten()
}

// GitHub renames are read from the package index. Checkout matching never contacts GitHub.
static PENDING_ORIGINS: LazyLock<Mutex<HashMap<String, std::time::Instant>>> = LazyLock::new(Default::default);

fn github_parts(origin: &str) -> Option<(&str, &str)> {
    use crate::cli::definition::github::valid_repo_part;
    let (owner, repo) = origin.strip_prefix("github.com/")?.split_once('/')?;
    (valid_repo_part(owner) && valid_repo_part(repo)).then_some((owner, repo))
}

pub(in crate::gateway) fn canonical_origin(home: &Path, origin: String) -> String {
    let Some((owner, repo)) = github_parts(&origin) else { return origin; };
    let lookup = || -> Option<(String, i64)> {
        let path = home.join("cache/index.db");
        if !path.symlink_metadata().ok()?.is_file() { return None; }
        let library = libraries::load_pinned("db").ok()?;
        let mut db = state::open_plain_read_only(&library, &path).ok()?;
        let mut row = None;
        bound_rows(&mut db, DB_PREPARE, b"SELECT json_array(coalesce(json_extract(CAST(body AS TEXT),'$.name'),''),coalesce(json_extract(CAST(body AS TEXT),'$.checked_at_unix'),0)) FROM github_metadata WHERE bucket=CAST('github_repo_name' AS BLOB) AND key=CAST(? AS BLOB)", &[&text_param(&format!("{owner}\0{repo}"))], 1, |data| {
            row = Some(serde_json::from_str::<(String,i64)>(&db_string(data)?).map_err(|_| "invalid GitHub alias")?);
            Ok(())
        }).ok()?;
        row
    };
    let (alias, checked) = lookup().unwrap_or_default();
    if now_ms().is_ok_and(|now| (now / 1000).saturating_sub(checked) > 24 * 60 * 60)
        && std::env::var("AGENTPACK_ACTIVE_PROBES").as_deref() != Ok("0") {
        PENDING_ORIGINS.lock().unwrap().entry(origin.clone()).or_insert_with(std::time::Instant::now);
    }
    let candidate = format!("github.com/{}", alias.to_ascii_lowercase());
    if github_parts(&candidate).is_some() { candidate } else { origin }
}

fn rekey_cached_origins(db: &mut Handle, home: &Path) -> Result<bool, Failure> {
    let mut keys = Vec::new();
    bound_rows(db, DB_PREPARE, b"SELECT DISTINCT project_key FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND project_key LIKE 'github.com/%'", &[], 1, |row| {
        keys.push(db_string(row)?); Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    let mut changed = false;
    for key in keys {
        let current = canonical_origin(home, key.clone());
        if current != key {
            super::pack::promote::rekey_origin(db, &key, &current)?;
            changed = true;
        }
    }
    Ok(changed)
}

pub(in crate::gateway) fn refresh_origins(g: &mut Gateway, stop: Arc<std::sync::atomic::AtomicBool>) {
    use crate::cli::definition::github::Client;
    use std::{sync::atomic::Ordering, thread, time::{Duration, Instant}};
    let home = g.archive.home.to_owned();
    let logs = g.logs.hook.logs();
    let fail = move |reason: &str| {
        let mut event = crate::state::obs::Event::new(&logs.node, "gateway", "background", "gateway.project_origins", "");
        event.fail(reason);
        logs.record(event);
    };
    if let Err((_, reason)) = rekey_cached_origins(g.db, &home) { fail(reason); }
    let report = fail.clone();
    let interval = std::env::var("AGENTPACK_TEST_ORIGINS_INTERVAL_MS").ok()
        .and_then(|ms| ms.parse::<u64>().ok()).filter(|&ms| ms > 0)
        .map(Duration::from_millis).unwrap_or(Duration::from_secs(60));
    if thread::Builder::new().name("project-origins".into()).spawn(move || {
        while !stop.load(Ordering::Acquire) {
            thread::sleep(interval);
            if stop.load(Ordering::Acquire) { break; }
            let due: Vec<_> = PENDING_ORIGINS.lock().unwrap().iter()
                .filter(|(_, when)| **when <= Instant::now()).map(|(origin, _)| origin.clone()).collect();
            let mut updated = false;
            if !due.is_empty() {
                let mut client = Client::with_timeout(&home, Duration::from_secs(10));
                for origin in due {
                    if stop.load(Ordering::Acquire) { break; }
                    let Some((owner, repo)) = github_parts(&origin) else { continue; };
                    if client.refresh_repo_name(owner, repo).is_ok() {
                        PENDING_ORIGINS.lock().unwrap().remove(&origin);
                        updated = true;
                    } else {
                        PENDING_ORIGINS.lock().unwrap().insert(origin, Instant::now() + Duration::from_secs(3600));
                        fail("GitHub repository name refresh failed");
                    }
                }
            }
            match crate::gateway::sessions::connection().map_err(|_| UNAVAILABLE).and_then(|mut db| rekey_cached_origins(&mut db, &home)) {
                Ok(changed) if changed || updated => {
                    LISTING_IDENTITIES.lock().unwrap().clear();
                    sessions::folders::invalidate_discovery();
                }
                Ok(_) => {},
                Err((_, reason)) => fail(reason),
            }
        }
    }).is_err() { report("Could not start project origin refresh"); }
}

pub(crate) fn origin_key(home: &Path, raw: &str) -> Option<String> {
    normalize_origin(raw, true).map(|origin| canonical_origin(home, origin))
}

pub(super) fn raw_origin(directory: &Path) -> Option<String> {
    normalize_origin(&git(directory, &["remote", "get-url", "origin"])?, true)
}

pub(super) fn discovery_origin(directory: &Path) -> Option<String> {
    use gix::config::{File, Source, file::Metadata};
    let git = directory.join(".git");
    if !git.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let path = git.join("config");
    if sessions::paths::requires_user_access(&path) {
        return None;
    }
    let bytes = metadata(&path, 1 << 20).ok()?;
    let config = File::from_bytes_no_includes(&bytes, Metadata::from(Source::Local), Default::default()).ok()?;
    let remote = config.string("remote.origin.url")?;
    normalize_origin(std::str::from_utf8(&remote).ok()?, false)
}

pub(in crate::gateway) fn origin(directory: &Path) -> Option<String> {
    let origin = raw_origin(directory)?;
    Some(match libraries::agentpack_home() {
        Some(home) => canonical_origin(&home, origin),
        None => origin,
    })
}

pub(in crate::gateway) fn key(directory: &Path, node: &str) -> Option<String> {
    origin(directory).or_else(|| local_key(directory, node))
}

pub(in crate::gateway) fn local_key(directory: &Path, node: &str) -> Option<String> {
    local_or_standalone_key(directory, node, common_dir(directory).as_deref())
}

fn local_or_standalone_key(directory: &Path, node: &str, common: Option<&Path>) -> Option<String> {
    if let Some(common) = common {
        return Some(format!("local:{node}:{}", common.display()));
    }
    if directory
        .join("agentpack.toml")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file())
    {
        return Some(format!(
            "dir:{node}:{}",
            canonical(directory).ok()?.display()
        ));
    }
    None
}

// Only listing reads use the short-lived cache. Mutations and explicit folder reads probe Git.
pub(super) type ListingCache<K, V> = Mutex<BTreeMap<K, (Instant, V)>>;

pub(super) fn listing_cached<K: Ord, V: Clone>(
    cache: &ListingCache<K, V>,
    key: K,
    read: impl FnOnce() -> V,
) -> V {
    const TTL: Duration = Duration::from_secs(30);
    if let Some((at, value)) = cache.lock().unwrap().get(&key) {
        if at.elapsed() < TTL {
            return value.clone();
        }
    }
    let value = read();
    let mut cache = cache.lock().unwrap();
    cache.retain(|_, (at, _)| at.elapsed() < TTL);
    cache.insert(key, (Instant::now(), value.clone()));
    value
}

type ListingIdentity = (Option<PathBuf>, Option<String>);
static LISTING_IDENTITIES: ListingCache<(PathBuf, String, String), ListingIdentity> =
    Mutex::new(BTreeMap::new());

pub(super) fn listing_identity(
    directory: &Path,
    node: &str,
    folder_id: Option<&str>,
) -> ListingIdentity {
    let read = || {
        let common = common_dir(directory);
        let real = common.as_ref().and_then(|_| canonical(directory).ok());
        let real = real.as_deref().unwrap_or(directory);
        let key = origin(real).or_else(|| local_or_standalone_key(real, node, common.as_deref()));
        (common, key)
    };
    match folder_id {
        Some(id) => listing_cached(&LISTING_IDENTITIES, (directory.into(), id.into(), node.into()), read),
        None => read(),
    }
}

pub(in crate::gateway) fn state_dir(home: &Path, directory: &Path) -> std::path::PathBuf {
    let digest = Sha256::digest(directory.to_string_lossy().as_bytes());
    let id: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    home.join("projects").join(id)
}

pub(super) fn folded_root(home: &Path, key: &str) -> PathBuf {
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

pub(super) fn journal_path(home: &Path, directory: &Path) -> PathBuf {
    home.join("registry")
        .join("transactions")
        .join(state_dir(home, directory).file_name().unwrap())
        .with_extension("json")
}

pub(super) fn mutation_lock(home: &Path, directory: &Path) -> io::Result<fs::File> {
    lock_definition(home, directory, false)
}

pub(super) fn lock_definition(
    home: &Path,
    directory: &Path,
    recover_pack: bool,
) -> io::Result<fs::File> {
    let state = state_dir(home, directory);
    let mut directories = fs::DirBuilder::new();
    directories.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directories.mode(0o700);
    }
    directories.create(&state)?;
    #[cfg(unix)]
    crate::state::bootstrap::ensure_private_home(&state).map_err(io::Error::other)?;
    #[cfg(windows)]
    crate::platform::private_directory(&state).map_err(io::Error::other)?;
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
    for path in restore
        .into_iter()
        .chain([state.join("staging-default.publish"), state.join("staging-definition.publish")])
    {
        if !path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Err(io::Error::other("project mutation needs recovery"));
        }
    }
    Ok(lock)
}

pub(in crate::gateway) fn metadata(path: &Path, max: u64) -> io::Result<Vec<u8>> {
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

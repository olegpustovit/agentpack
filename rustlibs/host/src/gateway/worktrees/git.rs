// The git executable for chat worktrees: go-git cannot add linked worktrees, so Go runs git too.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use zeroize::Zeroizing;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub(in crate::gateway) const TIMEOUT: Duration = Duration::from_secs(15);
// At most eight git processes at once, like Go's worktreeGitSlots.
static SLOTS: AtomicUsize = AtomicUsize::new(0);

pub(in crate::gateway) fn available() -> bool {
    which("git").is_some()
}

// paths.LookPathForBackground: never stat a privacy-protected candidate.
pub(in crate::gateway) fn which(program: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| {
            dir.join(if cfg!(windows) {
                format!("{program}.exe")
            } else {
                program.to_owned()
            })
        })
        .find(|candidate| !paths::requires_user_access(candidate) && candidate.is_file())
}

// network.RunGit: git -C dir with the machine's own credentials, never prompting. The error is
// git's stderr (git redacts credentials from URLs), capped at 600 bytes.
pub(in crate::gateway) fn run(
    dir: &Path,
    timeout: Duration,
    args: &[&str],
) -> Result<String, String> {
    run_env(dir, timeout, &[], args)
}

pub(in crate::gateway) fn run_env(
    dir: &Path,
    timeout: Duration,
    env: &[(&str, &str)],
    args: &[&str],
) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    while SLOTS
        .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < 8).then_some(n + 1)
        })
        .is_err()
    {
        if Instant::now() >= deadline {
            return Err("context deadline exceeded".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) {
            SLOTS.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let _slot = Slot;
    let exe = which("git").ok_or("exec: \"git\": executable file not found in $PATH")?;
    let mut command = Command::new(exe);
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    // A Git hook can pass repository-local paths that would override -C.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_PREFIX",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(key);
    }
    for (k, v) in env {
        command.env(k, v);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    let (stdout, stderr) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let read = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = pipe.read_to_end(&mut out);
            out
        })
    };
    let (out, err) = (read(Box::new(stdout)), read(Box::new(stderr)));
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let stdout = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default())
        .trim()
        .to_owned();
    match status {
        Some(s) if s.success() => Ok(stdout),
        _ if !stderr.is_empty() => Err(stderr[..stderr.floor_char_boundary(600)].to_owned()),
        Some(s) => Err(format!("git {}: {s}", args.join(" "))),
        None => Err(format!("git {}: signal: killed", args.join(" "))),
    }
}

pub(in crate::gateway) fn line(dir: &Path, args: &[&str]) -> Result<String, String> {
    run(dir, TIMEOUT, args).map(|out| out.trim().to_owned())
}

pub(in crate::gateway) fn worktree_slug(name: &str) -> String {
    let words = name
        .to_lowercase()
        .split_whitespace()
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    let invalid = regex_lite::Regex::new("[^a-z0-9]+").expect("valid worktree slug pattern");
    let sanitized = invalid.replace_all(&words, "-");
    let name = sanitized.trim_matches('-');
    let short = name[..name.len().min(40)].trim_end_matches('-');
    short.into()
}

pub(in crate::gateway) struct Worktree {
    pub path: String,
    pub branch: String,
    pub head: String,
    pub bare: bool,
}

// network.ListWorktrees: the main checkout comes first.
pub(in crate::gateway) fn list(main: &Path) -> Result<Vec<Worktree>, String> {
    let out = run(main, TIMEOUT, &["worktree", "list", "--porcelain", "-z"])?;
    Ok(out
        .split("\0\0")
        .filter_map(|block| {
            let mut entry = Worktree {
                path: String::new(),
                branch: String::new(),
                head: String::new(),
                bare: false,
            };
            for line in block.split('\0') {
                if let Some(path) = line.strip_prefix("worktree ") {
                    entry.path = paths::clean(path);
                } else if let Some(branch) = line.strip_prefix("branch ") {
                    entry.branch = branch.trim_start_matches("refs/heads/").to_owned();
                } else if let Some(head) = line.strip_prefix("HEAD ") {
                    if head.bytes().any(|b| b != b'0') {
                        entry.head = head.to_owned();
                    }
                } else if line == "bare" {
                    entry.bare = true;
                }
            }
            (!entry.path.is_empty()).then_some(entry)
        })
        .collect())
}

#[derive(Default, Clone, serde::Serialize)]
pub(in crate::gateway) struct Status {
    pub branch: String,
    pub head: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub upstream: String,
    pub ahead: i64,
    pub behind: i64,
    pub dirty: i64,
    pub untracked: i64,
    #[serde(skip)]
    pub unstaged: bool,
}

// readStatus parses git status --porcelain=v2 --branch.
pub(in crate::gateway) fn status(dir: &Path) -> Result<Status, String> {
    let out = run(
        dir,
        TIMEOUT,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "--branch",
        ],
    )?;
    let mut status = Status::default();
    for line in out.lines() {
        if let Some(head) = line.strip_prefix("# branch.oid ") {
            status.head = head.to_owned();
        } else if let Some(head) = line.strip_prefix("# branch.head ") {
            if head != "(detached)" {
                status.branch = head.to_owned();
            }
        } else if let Some(upstream) = line.strip_prefix("# branch.upstream ") {
            status.upstream = upstream.to_owned();
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let fields: Vec<&str> = ab.split_whitespace().collect();
            if let [ahead, behind] = fields[..] {
                status.ahead = ahead.trim_start_matches('+').parse().unwrap_or(0);
                status.behind = behind.trim_start_matches('-').parse().unwrap_or(0);
            }
        } else if line.starts_with("? ") {
            status.untracked += 1;
        } else if !line.is_empty() && !line.starts_with('#') && !line.starts_with("! ") {
            status.dirty += 1;
            let b = line.as_bytes();
            status.unstaged = status.unstaged || b.len() < 4 || b[3] != b'.' || b[0] == b'u';
        }
    }
    if status.head == "(initial)" {
        status.head.clear();
    }
    Ok(status)
}

// aheadBehind counts commits of head missing from base and the reverse.
pub(in crate::gateway) fn ahead_behind(
    dir: &Path,
    base: &str,
    head: &str,
) -> Result<(i64, i64), String> {
    let out = line(
        dir,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{base}...{head}"),
        ],
    )?;
    match out.split_whitespace().collect::<Vec<_>>()[..] {
        [behind, ahead] => Ok((ahead.parse().unwrap_or(0), behind.parse().unwrap_or(0))),
        _ => Err("unexpected rev-list output".into()),
    }
}

// merged reports whether every commit on head is already in base.
pub(in crate::gateway) fn merged(dir: &Path, base: &str, head: &str) -> bool {
    run(dir, TIMEOUT, &["merge-base", "--is-ancestor", head, base]).is_ok()
}

pub(in crate::gateway) fn worktrees_root(folder: &str) -> String {
    Path::new(folder)
        .join("worktrees")
        .to_string_lossy()
        .into_owned()
}

fn relative(root: &str, dir: &str) -> Option<Vec<String>> {
    let dir = paths::clean(dir);
    let rest = dir.strip_prefix(&paths::clean(root))?;
    let sep = std::path::MAIN_SEPARATOR;
    if !rest.is_empty() && !rest.starts_with(sep) {
        return None;
    }
    Some(
        rest.split(sep)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

// insideWorktrees: dir is a worktree folder (or below one) under folder.
pub(in crate::gateway) fn inside_worktrees(folder: &str, dir: &str) -> bool {
    Path::new(dir).is_absolute()
        && relative(&worktrees_root(folder), dir).is_some_and(|parts| parts.len() >= 2)
}

// within reports whether dir is root or below it.
pub(in crate::gateway) fn within(root: &str, dir: &str) -> bool {
    relative(root, dir).is_some()
}

pub(in crate::gateway) fn project_hash(top: &str) -> String {
    Sha256::digest(top.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn same_file(a: &str, b: &str) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub(in crate::gateway) struct LinkedWorktree {
    pub main: String,
    pub root: String,
    pub main_head: String,
}

// worktreeMain: resolve the main folder and root of a trusted worktree.
pub(in crate::gateway) fn worktree_main(folder: &str, dir: &str) -> Result<LinkedWorktree, String> {
    const NOT: &str = "not a worktree of this project";
    if !inside_worktrees(folder, dir) || !available() {
        return Err(NOT.into());
    }
    let dir_path = Path::new(dir);
    let paths = run(
        dir_path,
        TIMEOUT,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ],
    )
    .map_err(|_| NOT)?;
    let mut lines = paths.lines();
    let (root, common) = match (lines.next(), lines.next(), lines.next()) {
        (Some(root), Some(common), None) => (root.trim().to_owned(), common.trim().to_owned()),
        // An embedded newline is ambiguous in combined output. Ask for each path separately.
        _ => (
            line(dir_path, &["rev-parse", "--show-toplevel"]).map_err(|_| NOT)?,
            line(
                dir_path,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )
            .map_err(|_| NOT)?,
        ),
    };
    let common = paths::clean(&common);
    if Path::new(&common).file_name().is_none_or(|n| n != ".git") {
        return Err(NOT.into());
    }
    let top = Path::new(&common)
        .parent()
        .ok_or(NOT)?
        .to_string_lossy()
        .into_owned();
    let real = std::fs::canonicalize(dir).map_err(|_| NOT)?;
    let root_real = std::fs::canonicalize(&root).map_err(|_| NOT)?;
    let rel = real
        .strip_prefix(&root_real)
        .map_err(|_| NOT)?
        .to_path_buf();
    let listed = list(Path::new(&top)).map_err(|_| NOT)?;
    let Some((main, linked)) = listed.split_first() else {
        return Err(NOT.into());
    };
    if !linked.iter().any(|w| same_file(&w.path, &root)) {
        return Err(NOT.into());
    }
    // Hand the root back in dir's spelling, so it stays comparable with paths built from folder.
    let mut spelled = PathBuf::from(paths::clean(dir));
    for _ in rel.components() {
        spelled.pop();
    }
    Ok(LinkedWorktree {
        main: paths::clean(&Path::new(&top).join(&rel).to_string_lossy()),
        root: spelled.to_string_lossy().into_owned(),
        main_head: main.head.clone(),
    })
}

// removeWorktree: without discard git refuses a tree with changes. An orphan whose repository
// is gone is deleted; one whose repository opens but failed the trust check never is.
pub(in crate::gateway) fn remove(folder: &str, root: &str, discard: bool) -> Result<(), String> {
    let parent = Path::new(root)
        .parent()
        .and_then(Path::parent)
        .map(|p| p.to_string_lossy().into_owned());
    if !inside_worktrees(folder, root) || parent.as_deref() != Some(worktrees_root(folder).as_str())
    {
        return Err("not a worktree of this project".into());
    }
    match worktree_main(folder, root) {
        Err(e) => {
            if line(Path::new(root), &["rev-parse", "--git-common-dir"]).is_ok() {
                return Err(e);
            }
            std::fs::remove_dir_all(root).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e.to_string())
                }
            })
        }
        Ok(LinkedWorktree {
            main, root: top, ..
        }) => {
            let mut args = vec!["worktree", "remove"];
            if discard {
                args.push("--force");
            }
            args.push(&top);
            run(Path::new(&main), TIMEOUT, &args).map(drop)
        }
    }
}

// dirSize sums regular file sizes below dir, cached for ten minutes because it walks the tree.
pub(in crate::gateway) fn dir_size(dir: &str) -> i64 {
    static CACHE: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<String, (Instant, i64)>>,
    > = std::sync::LazyLock::new(Default::default);
    if let Some((at, size)) = CACHE.lock().unwrap().get(dir) {
        if at.elapsed() < Duration::from_secs(600) {
            return *size;
        }
    }
    fn walk(path: &Path) -> i64 {
        let Ok(entries) = std::fs::read_dir(path) else {
            return 0;
        };
        entries
            .flatten()
            .map(|entry| match entry.file_type() {
                Ok(t) if t.is_file() => entry.metadata().map_or(0, |m| m.len() as i64),
                Ok(t) if t.is_dir() => walk(&entry.path()),
                _ => 0,
            })
            .sum()
    }
    let size = walk(Path::new(dir));
    CACHE
        .lock()
        .unwrap()
        .insert(dir.to_owned(), (Instant::now(), size));
    size
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_paths() {
        assert!(inside_worktrees("/h", "/h/worktrees/0123456789abcdef/fix"));
        assert!(inside_worktrees(
            "/h",
            "/h/worktrees/0123456789abcdef/fix/sub"
        ));
        assert!(!inside_worktrees("/h", "/h/worktrees/0123456789abcdef"));
        assert!(!inside_worktrees("/h", "/h/worktreesx/a/b"));
        assert!(within("/a/b", "/a/b") && within("/a/b", "/a/b/c") && !within("/a/b", "/a/bc"));
        assert_eq!(project_hash("/repo").len(), 16);
    }

    #[test]
    fn dirty_worktree_removal_fails_quickly() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().to_string_lossy().into_owned();
        let main = scratch.path().join("repo");
        std::fs::create_dir(&main).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let mut all = vec![
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "init.defaultBranch=main",
            ];
            all.extend(args);
            run(dir, TIMEOUT, &all).unwrap()
        };
        git(&main, &["init"]);
        std::fs::write(main.join("a"), "a").unwrap();
        git(&main, &["add", "a"]);
        git(&main, &["commit", "-m", "a"]);
        let root = scratch
            .path()
            .join("worktrees")
            .join("0123456789abcdef")
            .join("w");
        git(
            &main,
            &["worktree", "add", "-b", "w", &root.to_string_lossy()],
        );
        std::fs::write(root.join("a"), "b").unwrap();
        let started = Instant::now();
        let removed = remove(&folder, &root.to_string_lossy(), false);
        assert!(removed.is_err(), "{removed:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(remove(&folder, &root.to_string_lossy(), true).is_ok());
        assert!(!root.exists());
    }
}

pub(in crate::gateway) fn run_github(
    dir: &Path,
    timeout: Duration,
    token: &str,
    remote: &str,
    args: &[&str],
) -> Result<(), String> {
    let allowed = url::Url::parse(remote).is_ok_and(|remote| {
        remote.scheme() == "https"
            && remote.host_str() == Some("github.com")
            && remote.port().is_none()
    });
    if !allowed || token.is_empty() {
        return run(dir, timeout, args).map(|_| ());
    }
    let basic = Zeroizing::new(
        STANDARD.encode(Zeroizing::new(format!("x-access-token:{token}")).as_bytes()),
    );
    let header = Zeroizing::new(format!("Authorization: Basic {}", basic.as_str()));
    run_env(
        dir,
        timeout,
        &[
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "credential.helper"),
            ("GIT_CONFIG_VALUE_0", ""),
            ("GIT_CONFIG_KEY_1", "http.https://github.com/.extraHeader"),
            ("GIT_CONFIG_VALUE_1", header.as_str()),
        ],
        args,
    )
    .map(|_| ())
    .map_err(|error| {
        error
            .replace(token, "[redacted]")
            .replace(basic.as_str(), "[redacted]")
    })
}

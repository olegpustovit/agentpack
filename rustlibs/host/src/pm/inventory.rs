use std::{path::Path, process::ExitCode};

#[cfg(target_os = "linux")]
pub(crate) fn verify_prepared(generation: &Path, owner: u32, required: bool) -> bool {
    linux::verify_prepared(generation, owner, required, false).is_ok()
}

#[cfg(target_os = "linux")]
pub(super) fn write_and_verify(generation: &Path, owner: u32) -> Result<(), (u8, String)> {
    linux::inventory(std::ffi::OsStr::new("write"), generation)?;
    linux::verify_prepared(generation, owner, true, true)
}

#[cfg(target_os = "linux")]
pub(super) fn verify_claude_only(generation: &Path, owner: u32) -> Result<(), (u8, String)> {
    linux::verify_prepared(generation, owner, true, true)
}

pub(crate) fn run(action: &std::ffi::OsStr, generation: &Path) -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        match linux::inventory(action, generation) {
            Ok(()) => ExitCode::SUCCESS,
            Err((code, message)) => {
                eprintln!("{message}");
                ExitCode::from(code)
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (action, generation);
        eprintln!("stage inventory is unsupported on this platform");
        ExitCode::from(2)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use rustix::fs::{
        openat, readlinkat, renameat_with, statat, AtFlags, Dir, FileType, Mode, OFlags,
        RenameFlags, Stat, CWD,
    };
    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};
    use std::{
        collections::BTreeMap,
        ffi::OsStr,
        fs::{self, File},
        io::{Read, Write},
        os::unix::{fs::PermissionsExt, io::OwnedFd},
        path::Path,
    };

    const RECORD: &str = ".staged.json";
    const BUNDLE: &str = "plugins/agentpack-bundle";
    const DIRECTORIES: &[&str] = &[
        "skills",
        "commands",
        "agents",
        "rules",
        "hooks",
        "agentpack-hooks",
    ];
    const FILES: &[&str] = &[
        ".lsp.json",
        ".claude-plugin/plugin.json",
        ".omp-plugin/plugin.json",
        ".mcp.json",
        "mcp.json",
        "mcp-code-servers.json",
        "mcp_config.json",
        "opencode.json",
        "agentpack-config.json",
        "agentpack-no-attribution.md",
        "AGENTS.md",
    ];
    const MAX_RECORD: usize = 16 * 1024 * 1024;
    const INPUT: OFlags = OFlags::RDONLY
        .union(OFlags::CLOEXEC)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::NONBLOCK);

    type Failure = (u8, String);
    type Entries = BTreeMap<String, Entry>;

    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        kind: String,
        digest: String,
        size: i64,
        mtime: i64,
        #[serde(default, skip_serializing)]
        project: bool,
    }

    fn fail(message: impl Into<String>) -> Failure {
        (1, message.into())
    }
    fn unsupported(message: impl Into<String>) -> Failure {
        (2, message.into())
    }
    fn io_failure(path: impl AsRef<Path>, error: impl std::fmt::Display) -> Failure {
        fail(format!("{}: {error}", path.as_ref().display()))
    }

    pub(super) fn verify_prepared(
        generation: &Path,
        owner: u32,
        required: bool,
        claude_only: bool,
    ) -> Result<(), Failure> {
        let root = openat(CWD, generation, INPUT | OFlags::DIRECTORY, Mode::empty())
            .map_err(|error| io_failure(generation, error))?;
        let file = match openat(&root, RECORD, INPUT, Mode::empty()) {
            Ok(file) => File::from(file),
            Err(rustix::io::Errno::NOENT) if !required => return Ok(()),
            Err(error) => return Err(io_failure(RECORD, error)),
        };
        verify(&root, generation, load(file, Some(owner), claude_only)?)
    }

    pub(super) fn inventory(action: &OsStr, generation: &Path) -> Result<(), Failure> {
        let write = match action.to_str() {
            Some("write") => true,
            Some("verify") => false,
            _ => {
                return Err(fail(
                    "usage: ap pm stage-inventory <write|verify> GENERATION",
                ))
            }
        };
        let root = openat(CWD, generation, INPUT | OFlags::DIRECTORY, Mode::empty())
            .map_err(|error| io_failure(generation, error))?;
        if !write {
            let file = openat(&root, RECORD, INPUT, Mode::empty())
                .map(File::from)
                .map_err(|error| io_failure(RECORD, error))?;
            return verify(&root, generation, load(file, None, true)?);
        }
        let bundle = bundle(&root)?
            .ok_or_else(|| fail(format!("missing {}", generation.join(BUNDLE).display())))?;
        let actual = snapshot(&bundle, true)?;
        let json = serde_json::to_string(&BTreeMap::from([("claude", actual)]))
            .map_err(|error| fail(error.to_string()))?;
        let json = json
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        if json.len() > MAX_RECORD {
            return Err(unsupported(
                "stage inventory exceeds the native input limit",
            ));
        }
        let mut temporary = tempfile::NamedTempFile::new_in(generation)
            .map_err(|error| io_failure(generation, error))?;
        let path = generation.join(RECORD);
        temporary
            .write_all(json.as_bytes())
            .and_then(|()| {
                temporary
                    .as_file()
                    .set_permissions(fs::Permissions::from_mode(0o644))
            })
            .and_then(|()| temporary.as_file().sync_all())
            .map_err(|error| io_failure(&path, error))?;
        renameat_with(
            &root,
            temporary.path().file_name().unwrap(),
            &root,
            RECORD,
            RenameFlags::NOREPLACE,
        )
        .map_err(|error| io_failure(&path, error))
    }

    fn bundle(root: &OwnedFd) -> Result<Option<OwnedFd>, Failure> {
        match subdir(root, "plugins")? {
            Some(plugins) => subdir(&plugins, "agentpack-bundle"),
            None => Ok(None),
        }
    }

    fn verify(root: &OwnedFd, generation: &Path, expected: Entries) -> Result<(), Failure> {
        let Some(bundle) = bundle(root)? else {
            return if expected.is_empty() {
                Ok(())
            } else {
                drift(vec!["missing   the staged claude root".into()])
            };
        };
        let actual = snapshot(&bundle, false)?;
        let bundle_path = generation.join(BUNDLE);
        let mut changes = Vec::new();
        for (relative, before) in &expected {
            let label = match actual.get(relative) {
                None => "missing  ",
                Some(after)
                    if (before.kind.as_str(), before.size, before.digest.as_str())
                        != (after.kind.as_str(), after.size, after.digest.as_str()) =>
                {
                    "modified "
                }
                _ => continue,
            };
            changes.push(format!("{label} {}", bundle_path.join(relative).display()));
        }
        for relative in actual
            .keys()
            .filter(|relative| !expected.contains_key(*relative))
        {
            changes.push(format!(
                "added     {}",
                bundle_path.join(relative).display()
            ));
        }
        drift(changes)
    }

    fn drift(mut changes: Vec<String>) -> Result<(), Failure> {
        if changes.is_empty() {
            return Ok(());
        }
        changes.sort_unstable();
        Err(fail(format!("staged tree does not match the last sync\n  {}\n  fix       agentpack sync   (rebuilds staging from the verified cache and reports what it replaced)", changes.join("\n  "))))
    }

    fn load(file: File, owner: Option<u32>, claude_only: bool) -> Result<Entries, Failure> {
        let before = rustix::fs::fstat(&file).map_err(|error| io_failure(RECORD, error))?;
        if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile
            || owner.is_some_and(|owner| before.st_uid != owner || before.st_mode & 0o022 != 0)
        {
            return Err(fail("stage inventory is not an owned regular file"));
        }
        let mut bytes = Vec::new();
        (&file)
            .take((MAX_RECORD + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| io_failure(RECORD, error))?;
        if bytes.len() > MAX_RECORD {
            return Err(unsupported(
                "stage inventory exceeds the native input limit",
            ));
        }
        let mut record: BTreeMap<String, Entries> =
            serde_json::from_slice(&bytes).map_err(|_| fail("invalid stage inventory"))?;
        let after = rustix::fs::fstat(&file).map_err(|error| io_failure(RECORD, error))?;
        if !same_file(&before, &after) {
            return Err(fail("stage inventory changed during verification"));
        }
        if claude_only && record.len() != 1 || !record.contains_key("claude") {
            return Err(unsupported(
                "stage inventory requires a Claude-only generation",
            ));
        }
        let entries = record.remove("claude").unwrap();
        for (path, entry) in &entries {
            if entry.project || !matches!(entry.kind.as_str(), "f" | "x" | "l") {
                return Err(unsupported(
                    "stage inventory contains project hard links or special files",
                ));
            }
            if !record_path(path)
                || entry.size < 0
                || (entry.kind != "l"
                    && (entry.digest.len() != 64
                        || !entry
                            .digest
                            .bytes()
                            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))))
            {
                return Err(fail("invalid stage inventory entry"));
            }
        }
        Ok(entries)
    }

    fn record_path(path: &str) -> bool {
        !path
            .split('/')
            .any(|part| matches!(part, "" | "." | "..") || part.contains('\0'))
            && (FILES.contains(&path)
                || path
                    .split_once('/')
                    .is_some_and(|(head, _)| DIRECTORIES.contains(&head)))
    }

    fn subdir(parent: &OwnedFd, name: &str) -> Result<Option<OwnedFd>, Failure> {
        match openat(parent, name, INPUT | OFlags::DIRECTORY, Mode::empty()) {
            Ok(fd) => Ok(Some(fd)),
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(error) => Err(io_failure(name, error)),
        }
    }

    fn snapshot(bundle: &OwnedFd, write: bool) -> Result<Entries, Failure> {
        let mut entries = BTreeMap::new();
        for &path in FILES {
            let directory;
            let (parent, name) = if let Some((head, name)) = path.split_once('/') {
                let Some(fd) = subdir(bundle, head)? else {
                    continue;
                };
                directory = fd;
                (&directory, name)
            } else {
                (bundle, path)
            };
            if let Some(info) = probe(parent, name, path)? {
                if FileType::from_raw_mode(info.st_mode) != FileType::Directory {
                    entries.insert(path.to_owned(), entry(parent, name, path, &info, write)?);
                }
            }
        }
        for &name in DIRECTORIES {
            if probe(bundle, name, name)?
                .is_some_and(|info| FileType::from_raw_mode(info.st_mode) == FileType::Directory)
            {
                let child = subdir(bundle, name)?
                    .ok_or_else(|| fail(format!("staged directory changed: {name}")))?;
                walk(&child, name, write, 0, &mut entries)?;
            }
        }
        Ok(entries)
    }

    fn probe(dir: &OwnedFd, name: &str, path: &str) -> Result<Option<Stat>, Failure> {
        match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(info) => Ok(Some(info)),
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(error) => Err(io_failure(path, error)),
        }
    }

    fn walk(
        dir: &OwnedFd,
        prefix: &str,
        write: bool,
        depth: usize,
        entries: &mut Entries,
    ) -> Result<(), Failure> {
        if depth == 128 {
            return Err(unsupported(
                "stage inventory nesting exceeds the native limit",
            ));
        }
        for child in Dir::read_from(dir).map_err(|error| io_failure(prefix, error))? {
            let child = child.map_err(|error| io_failure(prefix, error))?;
            let name = child
                .file_name()
                .to_str()
                .map_err(|_| unsupported("non-UTF-8 stage inventory path"))?;
            if matches!(name, "." | "..") {
                continue;
            }
            let path = format!("{prefix}/{name}");
            let info = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|error| io_failure(&path, error))?;
            if FileType::from_raw_mode(info.st_mode) == FileType::Directory {
                let child = subdir(dir, name)?
                    .ok_or_else(|| fail(format!("staged directory changed: {path}")))?;
                walk(&child, &path, write, depth + 1, entries)?;
            } else {
                entries.insert(path.clone(), entry(dir, name, &path, &info, write)?);
            }
        }
        Ok(())
    }

    fn entry(
        dir: &OwnedFd,
        name: &str,
        path: &str,
        info: &Stat,
        write: bool,
    ) -> Result<Entry, Failure> {
        let (kind, digest) = match FileType::from_raw_mode(info.st_mode) {
            FileType::RegularFile => {
                if write && info.st_nlink != 1 {
                    return Err(unsupported(format!(
                        "stage inventory provenance for hard link {path}"
                    )));
                }
                let mut file = openat(dir, name, INPUT, Mode::empty())
                    .map(File::from)
                    .map_err(|error| io_failure(path, error))?;
                let opened = rustix::fs::fstat(&file).map_err(|error| io_failure(path, error))?;
                if !same_file(info, &opened) {
                    return Err(fail(format!("staged file changed: {path}")));
                }
                let mut hash = Sha256::new();
                let mut buffer = [0; 32 * 1024];
                loop {
                    let size = file
                        .read(&mut buffer)
                        .map_err(|error| io_failure(path, error))?;
                    if size == 0 {
                        break;
                    }
                    hash.update(&buffer[..size]);
                }
                let kind = if info.st_mode & 0o111 != 0 { "x" } else { "f" };
                (
                    kind,
                    hash.finalize()
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect(),
                )
            }
            FileType::Symlink => {
                let target =
                    readlinkat(dir, name, Vec::new()).map_err(|error| io_failure(path, error))?;
                (
                    "l",
                    target
                        .to_str()
                        .map_err(|_| unsupported("non-UTF-8 stage inventory link target"))?
                        .to_owned(),
                )
            }
            _ => return Err(unsupported(format!("special staged file {path}"))),
        };
        let after = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|error| io_failure(path, error))?;
        if !same_file(info, &after) {
            return Err(fail(format!("staged file changed: {path}")));
        }
        let mtime = info
            .st_mtime
            .checked_mul(1_000_000_000)
            .and_then(|time| time.checked_add(info.st_mtime_nsec as i64))
            .ok_or_else(|| unsupported(format!("staged file timestamp outside range: {path}")))?;
        Ok(Entry {
            kind: kind.into(),
            digest,
            size: info.st_size,
            mtime,
            project: false,
        })
    }

    fn same_file(a: &Stat, b: &Stat) -> bool {
        (
            a.st_dev,
            a.st_ino,
            a.st_mode,
            a.st_size,
            a.st_mtime,
            a.st_mtime_nsec,
            a.st_ctime,
            a.st_ctime_nsec,
            a.st_nlink,
        ) == (
            b.st_dev,
            b.st_ino,
            b.st_mode,
            b.st_size,
            b.st_mtime,
            b.st_mtime_nsec,
            b.st_ctime,
            b.st_ctime_nsec,
            b.st_nlink,
        )
    }
}

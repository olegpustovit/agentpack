use std::path::Path;

#[cfg(not(target_os = "macos"))]
pub(in crate::gateway) fn background_read_blocked(_: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn protected(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_lowercase();
    let path = lower.strip_prefix("/system/volumes/data").unwrap_or(&lower);
    if ["/volumes", "/network"].iter().any(|root| {
        path == *root
            || path
                .strip_prefix(*root)
                .is_some_and(|rest| rest.starts_with('/'))
    }) || [
        ".photoslibrary",
        ".photolibrary",
        ".musiclibrary",
        ".tvlibrary",
        ".imovielibrary",
    ]
    .iter()
    .any(|ext| path.ends_with(ext))
    {
        return true;
    }
    let home = std::env::var("HOME").unwrap_or_default().to_lowercase();
    let home = home.strip_prefix("/system/volumes/data").unwrap_or(&home);
    let relative = path
        .strip_prefix("/users/")
        .and_then(|path| path.split_once('/'))
        .map(|(_, rest)| rest)
        .or_else(|| {
            (!home.is_empty() && home != "/")
                .then(|| path.strip_prefix(home)?.strip_prefix('/'))
                .flatten()
        });
    let Some(relative) = relative else {
        return false;
    };
    let mut parts = relative.split('/');
    match parts.next().unwrap_or_default() {
        "desktop" | "documents" | "downloads" | "pictures" | "movies" | "music" => true,
        "library" => match parts.next().unwrap_or_default() {
            "mobile documents" | "cloudstorage" | "containers" | "group containers" | "mail"
            | "messages" | "safari" | "calendars" | "reminders" | "addressbook" | "photos" => true,
            "application support" => parts.next() == Some("addressbook"),
            _ => false,
        },
        _ => false,
    }
}

#[cfg(target_os = "macos")]
fn blocked(path: &Path) -> bool {
    use std::{collections::VecDeque, fs, io, path::PathBuf};
    if protected(path) {
        return true;
    }
    let mut pending: VecDeque<_> = path.iter().map(|part| part.to_owned()).collect();
    let mut current = PathBuf::from("/");
    let mut hops = 0;
    while let Some(part) = pending.pop_front() {
        if part == "/" {
            current = PathBuf::from("/");
            continue;
        }
        if part == ".." {
            current.pop();
            continue;
        }
        if part == "." {
            continue;
        }
        let next = current.join(part);
        if protected(&next) {
            return true;
        }
        match fs::read_link(&next) {
            Ok(target) if hops < 40 => {
                if protected(&current.join(&target)) {
                    return true;
                }
                hops += 1;
                for part in target.iter().rev() {
                    pending.push_front(part.to_owned());
                }
            }
            Ok(_) => return true,
            Err(err) if err.raw_os_error() == Some(libc::EINVAL) => current = next,
            Err(err) => {
                return !matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                )
            }
        }
    }
    false
}

#[cfg(target_os = "macos")]
pub(in crate::gateway) fn background_read_blocked(directory: &Path) -> bool {
    let home = crate::libraries::agentpack_home();
    if crate::cli::definition::environment::project_requires_user_access(home.as_deref(), directory, blocked) {
        return true;
    }
    for root in directory.ancestors() {
        let marker = root.join(".git");
        if blocked(&marker) {
            return true;
        }
        let git_dir = match marker.metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(info) if info.is_dir() => marker,
            Ok(info) if info.is_file() => match target(&marker, "gitdir: ") {
                Ok(Some(dir)) if !blocked(&dir) => dir,
                _ => return true,
            },
            _ => return true,
        };
        return match target(&git_dir.join("commondir"), "") {
            Ok(Some(common)) => blocked(&common),
            Ok(None) => false,
            Err(()) => true,
        };
    }
    false
}

#[cfg(target_os = "macos")]
fn target(marker: &Path, prefix: &str) -> Result<Option<std::path::PathBuf>, ()> {
    if blocked(marker) {
        return Err(());
    }
    let marker = match marker.canonicalize() {
        Ok(path) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let bytes = super::checkout::metadata(&marker, 4096).map_err(|_| ())?;
    let line = std::str::from_utf8(&bytes).map_err(|_| ())?.trim();
    let path = line
        .strip_prefix(prefix)
        .filter(|path| !path.is_empty())
        .ok_or(())?;
    Ok(Some(marker.parent().ok_or(())?.join(path)))
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn defers_reads_through_protected_links() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join("checkout");
    std::os::unix::fs::symlink("/Users/project-parity/Documents/project", &link).unwrap();
    assert!(background_read_blocked(&link));
    assert!(!background_read_blocked(tmp.path()));
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn defers_reads_of_protected_bound_definitions() {
    let workspace = tempfile::tempdir().unwrap();
    let workspace = workspace.path().canonicalize().unwrap();
    let home = crate::libraries::agentpack_home().unwrap();
    let state = crate::cli::definition::state_dir(&home, &workspace);
    std::fs::create_dir_all(&state).unwrap();
    let binding = state.join("environment.toml");
    std::fs::write(&binding, "definition_root = '/Users/agentpack-parity/Documents/definition'\n").unwrap();
    let blocked = background_read_blocked(&workspace);
    std::fs::remove_file(binding).unwrap();
    assert!(blocked);
    assert!(!background_read_blocked(&workspace));
}

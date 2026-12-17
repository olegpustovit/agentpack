// Path rules shared by folder routes: Go's filepath.Clean and the macOS privacy check.
use std::path::Path;

// Go's filepath.Clean: slashes on Unix; on Windows either separator, a drive or UNC volume kept.
pub(in crate::gateway) fn clean(path: &str) -> String {
    clean_with(path, cfg!(windows))
}

fn clean_with(path: &str, windows: bool) -> String {
    if !windows {
        return clean_parts(path, '/');
    }
    let path = path.replace('/', "\\");
    let (volume, rest) = path.split_at(volume_len(&path));
    if rest.is_empty() {
        return if volume.starts_with("\\\\") {
            volume.to_owned()
        } else {
            format!("{volume}.")
        };
    }
    format!("{volume}{}", clean_parts(rest, '\\'))
}

// A drive letter or \\host\share.
// shortcut: \\?\ and \\.\ device paths are not recognized; no folder route accepts them yet.
fn volume_len(path: &str) -> usize {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return 2;
    }
    if let Some(rest) = path.strip_prefix("\\\\").filter(|r| !r.starts_with('\\')) {
        if let Some(host) = rest.find('\\').filter(|h| *h > 0) {
            let after = &rest[host + 1..];
            let share = after.find('\\').unwrap_or(after.len());
            if share > 0 {
                return 2 + host + 1 + share;
            }
        }
    }
    0
}

fn clean_parts(path: &str, sep: char) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let rooted = path.starts_with(sep);
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(sep) {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if rooted => {}
            part => parts.push(part),
        }
    }
    let joined = parts.join(&sep.to_string());
    match (rooted, joined.is_empty()) {
        (true, _) => format!("{sep}{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

// paths.RequiresUserAccess: whether an unsolicited read could trigger macOS privacy consent.
pub(in crate::gateway) fn requires_user_access(path: &Path) -> bool {
    if !cfg!(target_os = "macos") || !path.is_absolute() {
        return false;
    }
    let home = std::env::var("HOME").unwrap_or_default();
    protected(&path.to_string_lossy(), &home, |p| {
        std::fs::read_link(p).map(|l| l.to_string_lossy().into_owned())
    })
}

fn protected(path: &str, home: &str, readlink: impl Fn(&str) -> std::io::Result<String>) -> bool {
    let mut homes = vec![volume_path(home)];
    let check = |homes: &[String], path: &str| -> bool {
        let path = volume_path(path);
        let ext = path
            .rsplit('/')
            .next()
            .and_then(|name| name.rfind('.').map(|i| &name[i..]));
        if matches!(
            ext,
            Some(
                ".photoslibrary"
                    | ".photolibrary"
                    | ".musiclibrary"
                    | ".tvlibrary"
                    | ".imovielibrary"
            )
        ) {
            return true;
        }
        if ["/volumes", "/network"]
            .iter()
            .any(|root| path == *root || path.starts_with(&format!("{root}/")))
        {
            return true;
        }
        if let Some(users) = path.strip_prefix("/users/") {
            if users
                .split_once('/')
                .is_some_and(|(_, relative)| protected_home_path(relative))
            {
                return true;
            }
        }
        homes.iter().any(|home| {
            !home.is_empty()
                && home != "/"
                && path
                    .strip_prefix(&format!("{home}/"))
                    .is_some_and(protected_home_path)
        })
    };
    if check(&homes, &clean(path)) {
        return true;
    }
    if home.starts_with('/') {
        let first = homes.clone();
        if let (real, false) = resolve(home, |p| check(&first, p), &readlink) {
            if volume_path(&real) != homes[0] {
                homes.push(volume_path(&real));
            }
        }
    }
    resolve(path, |p| check(&homes, p), &readlink).1
}

fn volume_path(path: &str) -> String {
    // APFS normally ignores case. The data volume also exposes the same paths behind a firmlink.
    let path = path.to_lowercase();
    match path.strip_prefix("/system/volumes/data/") {
        Some(relative) => format!("/{relative}"),
        None => path,
    }
}

fn protected_home_path(relative: &str) -> bool {
    let (first, rest) = relative.split_once('/').unwrap_or((relative, ""));
    match first {
        "desktop" | "documents" | "downloads" | "pictures" | "movies" | "music" => true,
        "library" => match rest.split('/').next().unwrap_or_default() {
            "mobile documents" | "cloudstorage" | "containers" | "group containers" | "mail"
            | "messages" | "safari" | "calendars" | "reminders" | "addressbook" | "photos" => true,
            "application support" => {
                rest == "application support/addressbook"
                    || rest.starts_with("application support/addressbook/")
            }
            _ => false,
        },
        _ => false,
    }
}

// Resolve links one component at a time and stop before inspecting a protected component.
fn resolve(
    path: &str,
    protected: impl Fn(&str) -> bool,
    readlink: &impl Fn(&str) -> std::io::Result<String>,
) -> (String, bool) {
    let mut dir = "/".to_owned();
    let mut path = path.to_owned();
    let mut links = 0;
    while !path.is_empty() {
        let (part, remaining) = path
            .split_once('/')
            .map_or((path.clone(), String::new()), |(a, b)| {
                (a.to_owned(), b.to_owned())
            });
        path = remaining;
        match part.as_str() {
            "" | "." => continue,
            ".." => {
                dir = parent(&dir);
                continue;
            }
            _ => {}
        }
        let next = clean(&format!("{dir}/{part}"));
        if protected(&next) {
            return (String::new(), true);
        }
        match readlink(&next) {
            Ok(link) => {
                links += 1;
                if links > 40 {
                    return (String::new(), true);
                }
                if link.starts_with('/') {
                    dir = "/".into();
                }
                path = format!("{link}/{path}");
            }
            Err(e) if e.raw_os_error() == Some(libc_einval()) => dir = next,
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(libc_enotdir()) =>
            {
                return (String::new(), false);
            }
            Err(_) => return (String::new(), true),
        }
    }
    (dir, false)
}

fn parent(dir: &str) -> String {
    match dir.rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((head, _)) => head.into(),
    }
}

#[cfg(unix)]
fn libc_einval() -> i32 {
    libc::EINVAL
}
#[cfg(unix)]
fn libc_enotdir() -> i32 {
    libc::ENOTDIR
}
#[cfg(windows)]
fn libc_einval() -> i32 {
    -1
}
#[cfg(windows)]
fn libc_enotdir() -> i32 {
    -1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_matches_go() {
        for (input, want) in [
            ("", "."),
            ("/", "/"),
            ("a/../..", ".."),
            ("/../a//b/./c/", "/a/b/c"),
            ("a/b/../../c", "c"),
            ("../../x", "../../x"),
        ] {
            assert_eq!(clean_with(input, false), want, "{input}");
        }
        for (input, want) in [
            ("C:/a/../b/", "C:\\b"),
            ("c:", "c:."),
            ("C:..\\x", "C:..\\x"),
            ("\\\\host\\share\\a\\..\\b", "\\\\host\\share\\b"),
            ("\\\\host\\share", "\\\\host\\share"),
            ("/x/./y", "\\x\\y"),
            ("", "."),
        ] {
            assert_eq!(clean_with(input, true), want, "{input}");
        }
    }

    #[test]
    fn protected_matches_go_cases() {
        let none = |_: &str| Err(std::io::Error::from_raw_os_error(libc_einval()));
        assert!(protected("/Users/me/Documents/x", "/Users/me", none));
        assert!(protected("/Users/other/Desktop", "/Users/me", none));
        assert!(protected("/Volumes/USB", "/Users/me", none));
        assert!(protected(
            "/System/Volumes/Data/Users/me/Downloads",
            "/Users/me",
            none
        ));
        assert!(protected(
            "/Users/me/Library/Application Support/AddressBook",
            "/Users/me",
            none
        ));
        assert!(!protected(
            "/Users/me/Library/Application Support/Code",
            "/Users/me",
            none
        ));
        assert!(!protected("/Users/me/projects/app", "/Users/me", none));
        let link = |p: &str| {
            if p == "/Users/me/docs" {
                Ok("Documents".to_owned())
            } else {
                Err(std::io::Error::from_raw_os_error(libc_einval()))
            }
        };
        assert!(protected("/Users/me/docs/a", "/Users/me", link));
    }
}

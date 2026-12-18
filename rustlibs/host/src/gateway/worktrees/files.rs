use super::git;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io;
use std::path::{Component, Path};

pub(in crate::gateway) fn private_dir(path: &Path) -> Result<(), String> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).map_err(|e| e.to_string())?;
    if !path.symlink_metadata().map_err(|e| e.to_string())?.is_dir() {
        return Err("the worktree workspace is not a directory".into());
    }
    Ok(())
}

pub(in crate::gateway) fn copy_includes(source: &Path, destination: &Path) -> Result<bool, String> {
    let mut matcher = ignore::gitignore::GitignoreBuilder::new(source);
    for pattern in [
        ".env",
        ".env.*",
        "**/*.local.json",
        ".claude/settings.local.json",
    ] {
        matcher.add_line(None, pattern).map_err(|e| e.to_string())?;
    }
    let includes = source.join(".worktreeinclude");
    if let Ok(mut input) = open_regular(&includes) {
        let mut patterns = String::new();
        use std::io::Read;
        input
            .read_to_string(&mut patterns)
            .map_err(|e| e.to_string())?;
        for pattern in patterns.lines() {
            matcher.add_line(None, pattern).map_err(|e| e.to_string())?;
        }
    }
    let matcher = matcher.build().map_err(|e| e.to_string())?;
    let listing = git::run(
        source,
        git::TIMEOUT,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    )?;
    let mut copied = false;
    for entry in listing
        .split_terminator('\0')
        .filter(|entry| !entry.is_empty())
    {
        let relative = Path::new(entry.trim_end_matches('/'));
        let directory = entry.ends_with('/');
        if matcher.matched(relative, directory).is_ignore() {
            if !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err("invalid worktree include path".into());
            }
            copied |= copy_include(&source.join(relative), destination, relative).map_err(|error| {
                format!("copy worktree include {}: {error}", relative.display())
            })?;
        }
    }
    Ok(copied)
}

fn copy_include(source: &Path, destination: &Path, relative: &Path) -> Result<bool, String> {
    let mut copied = false;
    let walker = ignore::WalkBuilder::new(source)
        .standard_filters(false)
        .build();
    for entry in walker {
        let entry = entry.map_err(|e| e.to_string())?;
        let from = entry.path();
        let inside = from.strip_prefix(source).map_err(|e| e.to_string())?;
        let rel = if inside.as_os_str().is_empty() {
            relative.to_owned()
        } else {
            relative.join(inside)
        };
        let to = destination.join(&rel);
        let meta = from.symlink_metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() {
            create_inside(destination, &rel)?;
        } else if meta.is_symlink() {
            let link = from.read_link().map_err(|e| e.to_string())?;
            if !safe_link(inside, &link) {
                continue;
            }
            create_inside(destination, rel.parent().unwrap_or(Path::new("")))?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&link, &to).map_err(|e| e.to_string())?;
            #[cfg(windows)]
            if from.is_dir() {
                std::os::windows::fs::symlink_dir(&link, &to).map_err(|e| e.to_string())?;
            } else {
                std::os::windows::fs::symlink_file(&link, &to).map_err(|e| e.to_string())?;
            }
        } else if meta.is_file() {
            let mut original = open_regular(from).map_err(|e| e.to_string())?;
            create_inside(destination, rel.parent().unwrap_or(Path::new("")))?;
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                options.mode(meta.permissions().mode() & 0o777);
            }
            let mut file = options.open(&to).map_err(|e| e.to_string())?;
            io::copy(&mut original, &mut file).map_err(|e| e.to_string())?;
            #[cfg(windows)]
            file.set_permissions(meta.permissions())
                .map_err(|e| e.to_string())?;
        } else {
            continue;
        }
        copied = true;
    }
    Ok(copied)
}

fn safe_link(path: &Path, link: &Path) -> bool {
    if link.as_os_str().is_empty() {
        return false;
    }
    let mut depth = path
        .parent()
        .map_or(0, |parent| parent.components().count());
    for part in link.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

pub(in crate::gateway) fn create_inside(root: &Path, relative: &Path) -> Result<(), String> {
    let mut path = root.to_path_buf();
    for part in relative.components() {
        if !matches!(part, Component::Normal(_)) {
            return Err("invalid worktree include destination".into());
        }
        path.push(part);
        private_dir(&path)?;
    }
    Ok(())
}

fn open_regular(path: &Path) -> io::Result<fs::File> {
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        &mut open,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    );
    let file = open.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular worktree include file"));
    }
    Ok(file)
}

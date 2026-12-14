use crate::prepare::{copy_mode, copy_package_file, create_directory, is_link};
use std::{
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Debug)]
pub enum MarketplaceError {
    Unsupported,
    Io(io::Error),
}

impl From<io::Error> for MarketplaceError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

struct Entry {
    source: PathBuf,
    destination: PathBuf,
    file_mode: Option<u32>,
}

#[derive(Clone, Copy, Default)]
struct LinkWalk {
    links: u8,
    parents: u8,
}

/// Copies validated marketplace providers in overlay order. The caller owns an
/// exclusive, immutable source tree and an exclusive empty destination outside
/// it. Sources are nonempty relative directories ordered from lowest to highest
/// priority. Unsupported leaves the destination empty. The caller discards the
/// destination on a write failure and owns further normalization and promotion.
pub fn materialize_marketplace(
    root: &Path,
    destination: &Path,
    sources: &[&Path],
) -> Result<(), MarketplaceError> {
    materialize(root, destination, sources, false)
}

/// Materializes validated providers, following supported contained relative links.
/// Dangling links and directory cycles are skipped. The ownership, write error
/// and fallback contracts are the same as for materialize_marketplace.
#[cfg(any(unix, windows))]
pub fn materialize_linked_marketplace(
    root: &Path,
    destination: &Path,
    sources: &[&Path],
) -> Result<(), MarketplaceError> {
    materialize(root, destination, sources, true)
}

fn materialize(
    root: &Path,
    destination: &Path,
    sources: &[&Path],
    follow_links: bool,
) -> Result<(), MarketplaceError> {
    use MarketplaceError::Unsupported;
    for path in [root, destination] {
        let meta = fs::symlink_metadata(path)?;
        if is_link(&meta) || !meta.is_dir() {
            return Err(Unsupported);
        }
    }
    let root = root.canonicalize()?;
    let destination = destination.canonicalize()?;
    if sources.is_empty()
        || destination.starts_with(&root)
        || fs::read_dir(&destination)?.next().is_some()
    {
        return Err(Unsupported);
    }

    let mut plan = Vec::new();
    let mut pending = Vec::new();
    #[cfg(any(unix, windows))]
    let mut ancestors = Vec::new();
    for source in sources {
        let mut path = root.clone();
        for component in source.components() {
            let Component::Normal(name) = component else {
                return Err(Unsupported);
            };
            if cfg!(windows)
                && (name.as_encoded_bytes().contains(&b':') || follow_links && !windows_name(name))
            {
                return Err(Unsupported);
            }
            path.push(name);
            let meta = fs::symlink_metadata(&path)?;
            if is_link(&meta) || !meta.is_dir() {
                return Err(Unsupported);
            }
        }
        if path == root {
            return Err(Unsupported);
        }
        pending.push((path, destination.clone(), 0usize, LinkWalk::default()));
        while let Some((mut source, destination, depth, mut walk)) = pending.pop() {
            let mut meta = fs::symlink_metadata(&source)?;
            if is_link(&meta) {
                if !follow_links {
                    return Err(Unsupported);
                }
                let Some(resolved) = resolve_link(&root, source, &mut walk)? else {
                    continue;
                };
                (source, meta) = resolved;
            }
            if !meta.is_dir() && !meta.is_file() {
                return Err(Unsupported);
            }
            let file_mode = if meta.is_file() {
                Some(copy_mode(&source, &meta)?)
            } else {
                #[cfg(any(unix, windows))]
                if follow_links {
                    #[cfg(unix)]
                    let identity = {
                        use std::os::unix::fs::MetadataExt;
                        (meta.dev(), meta.ino())
                    };
                    #[cfg(windows)]
                    let identity = {
                        // Canonical Windows paths normalize directory case and short names.
                        let canonical = source.canonicalize().map_err(|_| Unsupported)?;
                        if !canonical.starts_with(&root) {
                            return Err(Unsupported);
                        }
                        canonical
                    };
                    ancestors.truncate(depth);
                    if ancestors.contains(&identity) {
                        continue;
                    }
                    ancestors.push(identity);
                }
                let mut children = fs::read_dir(&source)?.collect::<Result<Vec<_>, _>>()?;
                if cfg!(windows)
                    && follow_links
                    && children
                        .iter()
                        .any(|child| !windows_name(&child.file_name()))
                {
                    return Err(Unsupported);
                }
                children.sort_by_cached_key(fs::DirEntry::file_name);
                pending.extend(children.into_iter().rev().map(|child| {
                    (
                        child.path(),
                        destination.join(child.file_name()),
                        depth + 1,
                        walk,
                    )
                }));
                None
            };
            plan.push(Entry {
                source,
                destination,
                file_mode,
            });
        }
    }

    for entry in plan {
        let result = if let Some(mode) = entry.file_mode {
            copy_package_file(&entry.source, &entry.destination, mode, true)
        } else {
            match create_directory(&entry.destination) {
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists
                        && entry.destination.is_dir() =>
                {
                    Ok(())
                }
                result => result,
            }
        };
        result.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "copy marketplace source {} to {}: {error}",
                    entry.source.display(),
                    entry.destination.display()
                ),
            )
        })?;
    }
    Ok(())
}

// Resolve each component before opening it. Checking only the final canonical
// path would allow symlinks to leave the catalog and return through another link.
fn resolve_link(
    root: &Path,
    mut directory: PathBuf,
    walk: &mut LinkWalk,
) -> Result<Option<(PathBuf, fs::Metadata)>, MarketplaceError> {
    use MarketplaceError::Unsupported;
    let Some(name) = directory.file_name() else {
        return Err(Unsupported);
    };
    let mut pending = vec![name.to_os_string()];
    directory.pop();
    while let Some(name) = pending.pop() {
        if name == "." {
            continue;
        }
        if name == ".." {
            // Stay inside Go's Root restart budget even for long paths.
            if directory == root || walk.parents == 8 {
                return Err(Unsupported);
            }
            directory.pop();
            walk.parents += 1;
            continue;
        }
        let candidate = directory.join(name);
        let meta = match fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if is_link(&meta) {
            if walk.links == 8 {
                return Err(Unsupported);
            }
            walk.links += 1;
            if cfg!(windows) && !meta.is_symlink() {
                return Err(Unsupported);
            }
            let target = fs::read_link(&candidate).map_err(|error| {
                if cfg!(windows) {
                    Unsupported
                } else {
                    error.into()
                }
            })?;
            let bytes = target.as_os_str().as_encoded_bytes();
            if bytes.is_empty() {
                return Err(Unsupported);
            }
            if cfg!(windows) {
                if !windows_relative_target(&target) {
                    return Err(Unsupported);
                }
            } else if bytes.ends_with(b"/") || bytes.ends_with(b"/.") {
                // Path components discard terminal separators that require a directory.
                pending.push(OsString::from("."));
            }
            for component in target.components().rev() {
                match component {
                    Component::Normal(name) => pending.push(name.to_os_string()),
                    Component::ParentDir => pending.push(OsString::from("..")),
                    Component::CurDir => {}
                    _ => return Err(Unsupported),
                }
            }
        } else if pending.is_empty() {
            return Ok(Some((candidate, meta)));
        } else if meta.is_dir() {
            directory = candidate;
        } else {
            return Err(Unsupported);
        }
    }
    let meta = fs::symlink_metadata(&directory)?;
    Ok(Some((directory, meta)))
}

fn windows_relative_target(target: &Path) -> bool {
    let mut leading = true;
    for component in target.components() {
        match component {
            Component::Normal(name) if windows_name(name) => leading = false,
            Component::CurDir => (),
            Component::ParentDir if leading => (),
            // Windows collapses name/.. before opening name. Leave those paths to Go.
            _ => return false,
        }
    }
    true
}

fn windows_name(name: &std::ffi::OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    if bytes.is_empty()
        || bytes.starts_with(b" ")
        || bytes.ends_with(b" ")
        || bytes.ends_with(b".")
        || bytes
            .iter()
            .any(|byte| !byte.is_ascii_alphanumeric() && !matches!(byte, b'-' | b'_' | b'.' | b' '))
    {
        return false;
    }
    let stem = bytes
        .split(|&byte| matches!(byte, b'.' | b' '))
        .next()
        .unwrap_or_default();
    ![b"CON", b"PRN", b"AUX", b"NUL"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(*reserved))
        && !(stem.len() == 4
            && stem[3].is_ascii_digit()
            && (stem[..3].eq_ignore_ascii_case(b"COM") || stem[..3].eq_ignore_ascii_case(b"LPT")))
}

#[cfg(all(test, windows))]
#[test]
fn windows_links_require_plain_relative_components() {
    for path in [
        r"..\assets\readme.txt",
        r".\assets\",
        r"assets\.",
        r"docs\my notes.txt",
    ] {
        assert!(windows_relative_target(Path::new(path)), "{path}");
    }
    for path in [
        r"C:assets",
        r"C:\assets",
        r"\assets",
        r"\\?\C:\assets",
        r"missing\..\assets",
        r"note.txt:stream",
        r"dir.\file",
        r"CoM1.txt",
    ] {
        assert!(!windows_relative_target(Path::new(path)), "{path}");
    }
}

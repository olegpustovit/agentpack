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

/// Materializes validated providers, following contained relative POSIX links.
/// Dangling links and directory cycles are skipped. The ownership, write error
/// and fallback contracts are the same as for materialize_marketplace.
#[cfg(unix)]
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
    #[cfg(unix)]
    let mut ancestors = Vec::new();
    for source in sources {
        let mut path = root.clone();
        for component in source.components() {
            let Component::Normal(name) = component else {
                return Err(Unsupported);
            };
            if cfg!(windows) && name.as_encoded_bytes().contains(&b':') {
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
                #[cfg(unix)]
                if follow_links {
                    use std::os::unix::fs::MetadataExt;
                    let identity = (meta.dev(), meta.ino());
                    ancestors.truncate(depth);
                    if ancestors.contains(&identity) {
                        continue;
                    }
                    ancestors.push(identity);
                }
                let mut children = fs::read_dir(&source)?.collect::<Result<Vec<_>, _>>()?;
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
            let target = fs::read_link(&candidate)?;
            let bytes = target.as_os_str().as_encoded_bytes();
            if bytes.is_empty() {
                return Err(Unsupported);
            }
            if bytes.ends_with(b"/") || bytes.ends_with(b"/.") {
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

use crate::prepare::{copy_mode, copy_package_file, create_directory, is_link};
use std::{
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
        pending.push((path, destination.clone()));
        while let Some((source, destination)) = pending.pop() {
            let meta = fs::symlink_metadata(&source)?;
            if is_link(&meta) || (!meta.is_dir() && !meta.is_file()) {
                return Err(Unsupported);
            }
            let file_mode = if meta.is_file() {
                Some(copy_mode(&source, &meta)?)
            } else {
                let mut children = fs::read_dir(&source)?.collect::<Result<Vec<_>, _>>()?;
                children.sort_by_cached_key(fs::DirEntry::file_name);
                pending.extend(
                    children
                        .into_iter()
                        .rev()
                        .map(|child| (child.path(), destination.join(child.file_name()))),
                );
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

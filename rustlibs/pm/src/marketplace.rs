use crate::prepare::{copy_mode, copy_package_file, create_directory, is_link};
use std::{
    cell::RefCell,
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

#[derive(Default)]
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

#[derive(Default)]
struct MarketplaceScratch {
    source: PathBuf,
    destination: PathBuf,
    plan: Plan,
}

#[derive(Default)]
struct Plan {
    entries: Vec<Entry>,
    used: usize,
    #[cfg(unix)]
    ancestors: Vec<(u64, u64)>,
    #[cfg(windows)]
    ancestors: Vec<PathBuf>,
}

thread_local! {
    static SCRATCH: RefCell<MarketplaceScratch> = RefCell::default();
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
    materialize(root, destination, sources.iter().copied(), false)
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
    materialize(root, destination, sources.iter().copied(), true)
}

pub(crate) fn materialize<'a>(
    root: &Path,
    destination: &Path,
    sources: impl Iterator<Item = &'a Path>,
    follow_links: bool,
) -> Result<(), MarketplaceError> {
    use MarketplaceError::Unsupported;
    for path in [root, destination] {
        let meta = fs::symlink_metadata(path)?;
        if is_link(&meta) || !meta.is_dir() {
            return Err(Unsupported);
        }
    }
    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    let (mut root_buffer, mut destination_buffer) = ([0; 4096], [0; 4096]);
    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    let (root, destination) = (
        crate::tree::unix::canonical(root, &mut root_buffer)?,
        crate::tree::unix::canonical(destination, &mut destination_buffer)?,
    );
    #[cfg(not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )))]
    let (root, destination) = (&*root.canonicalize()?, &*destination.canonicalize()?);
    let mut sources = sources.peekable();
    if sources.peek().is_none() || destination.starts_with(root) || !directory_empty(destination)? {
        return Err(Unsupported);
    }
    SCRATCH.with_borrow_mut(|scratch| {
        let MarketplaceScratch {
            source,
            destination: target,
            plan,
        } = scratch;
        plan.used = 0;
        for provider in sources {
            source.clear();
            source.push(root);
            for component in provider.components() {
                let Component::Normal(name) = component else {
                    return Err(Unsupported);
                };
                if cfg!(windows)
                    && (name.as_encoded_bytes().contains(&b':')
                        || follow_links && !windows_name(name))
                {
                    return Err(Unsupported);
                }
                source.push(name);
                let meta = fs::symlink_metadata(&source)?;
                if is_link(&meta) || !meta.is_dir() {
                    return Err(Unsupported);
                }
            }
            if source == root {
                return Err(Unsupported);
            }
            target.clear();
            target.push(destination);
            Planner {
                root,
                plan,
                follow_links,
            }
            .entry(source, target, 0, LinkWalk::default())?;
        }
        plan.apply()
    })
}

struct Planner<'a> {
    root: &'a Path,
    plan: &'a mut Plan,
    follow_links: bool,
}

impl Planner<'_> {
    fn entry(
        &mut self,
        source: &mut PathBuf,
        destination: &mut PathBuf,
        depth: usize,
        mut walk: LinkWalk,
    ) -> Result<(), MarketplaceError> {
        use MarketplaceError::Unsupported;
        // Bound stack use and open directory descriptors when following nested providers.
        if depth == 64 {
            return Err(Unsupported);
        }
        let meta = fs::symlink_metadata(&source)?;
        if is_link(&meta) {
            if !self.follow_links {
                return Err(Unsupported);
            }
            let Some((mut resolved, meta)) = resolve_link(self.root, source.clone(), &mut walk)?
            else {
                return Ok(());
            };
            return self.resolved(&mut resolved, destination, depth, walk, meta);
        }
        self.resolved(source, destination, depth, walk, meta)
    }

    fn resolved(
        &mut self,
        source: &mut PathBuf,
        destination: &mut PathBuf,
        depth: usize,
        walk: LinkWalk,
        meta: fs::Metadata,
    ) -> Result<(), MarketplaceError> {
        use MarketplaceError::Unsupported;
        if meta.is_file() {
            self.plan
                .add(source, destination, Some(copy_mode(source, &meta)?));
            return Ok(());
        }
        if !meta.is_dir() {
            return Err(Unsupported);
        }
        #[cfg(any(unix, windows))]
        if self.follow_links {
            #[cfg(unix)]
            let identity = {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino())
            };
            #[cfg(windows)]
            let identity = {
                // Canonical Windows paths normalize directory case and short names.
                let canonical = source.canonicalize().map_err(|_| Unsupported)?;
                if !canonical.starts_with(self.root) {
                    return Err(Unsupported);
                }
                canonical
            };
            self.plan.ancestors.truncate(depth);
            if self.plan.ancestors.contains(&identity) {
                return Ok(());
            }
            self.plan.ancestors.push(identity);
        }
        self.plan.add(source, destination, None);
        let mut directory = Directory::open(source)?;
        while let Some(name) = directory.next_name()? {
            if cfg!(windows) && self.follow_links && !windows_name(name) {
                return Err(Unsupported);
            }
            source.push(name);
            destination.push(name);
            self.entry(source, destination, depth + 1, walk)?;
            source.pop();
            destination.pop();
        }
        Ok(())
    }
}

impl Plan {
    fn add(&mut self, source: &Path, destination: &Path, file_mode: Option<u32>) {
        if self.used == self.entries.len() {
            self.entries.push(Entry::default());
        }
        let entry = &mut self.entries[self.used];
        self.used += 1;
        entry.source.clear();
        entry.source.push(source);
        entry.destination.clear();
        entry.destination.push(destination);
        entry.file_mode = file_mode;
    }

    fn apply(&self) -> Result<(), MarketplaceError> {
        for entry in &self.entries[..self.used] {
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
}

fn directory_empty(path: &Path) -> io::Result<bool> {
    Ok(Directory::open(path)?.next_name()?.is_none())
}

#[cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
use crate::tree::unix::Directory;

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
struct Directory {
    entries: fs::ReadDir,
    name: OsString,
}

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            entries: fs::read_dir(path)?,
            name: OsString::new(),
        })
    }

    fn next_name(&mut self) -> io::Result<Option<&std::ffi::OsStr>> {
        let Some(entry) = self.entries.next().transpose()? else {
            return Ok(None);
        };
        self.name = entry.file_name();
        Ok(Some(&self.name))
    }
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

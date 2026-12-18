use crate::prepare::{copy_mode, copy_package_file, create_directory, is_link, symlink_metadata};
#[cfg(windows)]
use crate::windows_fs::{self, Directory, Metadata};
#[cfg(not(windows))]
use std::fs::Metadata;
use std::{
    cell::RefCell,
    ffi::OsStr,
    io,
    ops::Range,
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
}

#[derive(Default)]
struct MarketplaceScratch {
    source: PathBuf,
    destination: PathBuf,
    #[cfg(windows)]
    canonical_root: PathBuf,
    #[cfg(windows)]
    canonical_destination: PathBuf,
    plan: Plan,
}

#[derive(Default)]
struct Plan {
    entries: Vec<Entry>,
    used: usize,
    link_paths: Vec<PathBuf>,
    link: LinkScratch,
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

pub(crate) fn materialize(
    root: &Path,
    destination: &Path,
    sources: impl Iterator<Item = impl AsRef<Path>>,
    follow_links: bool,
) -> Result<(), MarketplaceError> {
    use MarketplaceError::Unsupported;
    for path in [root, destination] {
        let meta = symlink_metadata(path)?;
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
        windows,
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )))]
    let (root, destination) = (&*root.canonicalize()?, &*destination.canonicalize()?);
    let mut sources = sources.peekable();
    SCRATCH.with_borrow_mut(|scratch| {
        let MarketplaceScratch {
            source,
            destination: target,
            #[cfg(windows)]
            canonical_root,
            #[cfg(windows)]
            canonical_destination,
            plan,
        } = scratch;
        #[cfg(windows)]
        let (root, destination) = {
            windows_fs::canonical(root, canonical_root)?;
            windows_fs::canonical(destination, canonical_destination)?;
            (canonical_root.as_path(), canonical_destination.as_path())
        };
        if sources.peek().is_none()
            || destination.starts_with(root)
            || !directory_empty(destination)?
        {
            return Err(Unsupported);
        }
        plan.used = 0;
        for provider in sources {
            source.clear();
            source.push(root);
            for component in provider.as_ref().components() {
                let Component::Normal(name) = component else {
                    return Err(Unsupported);
                };
                if cfg!(windows)
                    && (name.as_encoded_bytes().contains(&b':')
                        || follow_links && !windows_name(name))
                {
                    return Err(Unsupported);
                }
                push_component(source, name);
                let meta = symlink_metadata(&source)?;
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
                seed_destination: None,
            }
            .entry(source, target, 0, LinkWalk::default())?;
        }
        plan.apply(false)
    })
}

#[cfg(any(
    windows,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(crate) fn seed(
    root: &Path,
    destination: &Path,
    entries: impl Iterator<Item = impl AsRef<Path>>,
) -> Result<(), MarketplaceError> {
    use MarketplaceError::Unsupported;
    if !root.is_absolute() || !destination.is_absolute() {
        return Err(Unsupported);
    }
    let source_meta = match symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !is_link(&source_meta) && !source_meta.is_dir() {
        return Err(Unsupported);
    }
    let destination_exists = match symlink_metadata(destination) {
        Ok(meta) if !is_link(&meta) && meta.is_dir() => true,
        Ok(_) => return Err(Unsupported),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    #[cfg(unix)]
    let (mut root_buffer, mut destination_buffer) = ([0; 4096], [0; 4096]);
    #[cfg(unix)]
    let root = match crate::tree::unix::canonical(root, &mut root_buffer) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    #[cfg(unix)]
    let destination = if destination_exists {
        crate::tree::unix::canonical(destination, &mut destination_buffer)?
    } else {
        destination
    };
    SCRATCH.with_borrow_mut(|scratch| {
        let MarketplaceScratch {
            source,
            destination: target,
            #[cfg(windows)]
            canonical_root,
            #[cfg(windows)]
            canonical_destination,
            plan,
        } = scratch;
        #[cfg(windows)]
        let (root, destination) = {
            match windows_fs::canonical(root, canonical_root) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            }
            let destination = if destination_exists {
                windows_fs::canonical(destination, canonical_destination)?;
                canonical_destination.as_path()
            } else {
                destination
            };
            (canonical_root.as_path(), destination)
        };
        if destination.starts_with(root) || root.starts_with(destination) {
            return Err(Unsupported);
        }
        plan.used = 0;
        for entry in entries {
            let mut components = entry.as_ref().components();
            let (Some(Component::Normal(name)), None) = (components.next(), components.next())
            else {
                return Err(Unsupported);
            };
            if cfg!(windows) && !windows_name(name) {
                return Err(Unsupported);
            }
            source.clear();
            source.push(root);
            push_component(source, name);
            match symlink_metadata(&source) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
            target.clear();
            target.push(destination);
            push_component(target, name);
            Planner {
                root,
                plan,
                follow_links: false,
                seed_destination: Some(destination),
            }
            .entry(source, target, 0, LinkWalk::default())?;
        }
        for entry in &plan.entries[..plan.used] {
            match symlink_metadata(&entry.destination) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
                Ok(meta) if !is_link(&meta) && entry.file_mode.is_some() && meta.is_file() => {}
                Ok(meta) if !is_link(&meta) && entry.file_mode.is_none() && meta.is_dir() => {}
                Ok(_) => return Err(Unsupported),
            }
        }
        if !destination_exists && plan.used != 0 {
            let mut create = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                create.mode(0o755);
            }
            create.recursive(true).create(destination)?;
        }
        plan.apply(true)
    })
}

struct Planner<'a> {
    root: &'a Path,
    plan: &'a mut Plan,
    follow_links: bool,
    seed_destination: Option<&'a Path>,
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
        let meta = symlink_metadata(&source)?;
        if is_link(&meta) {
            if let Some(seed_root) = self.seed_destination {
                return self.seed_link(seed_root, source, destination, depth);
            }
            if !self.follow_links {
                return Err(Unsupported);
            }
            if self.plan.link_paths.len() <= depth {
                self.plan.link_paths.resize_with(depth + 1, PathBuf::new);
            }
            let mut resolved = std::mem::take(&mut self.plan.link_paths[depth]);
            let result = match self
                .plan
                .link
                .resolve(self.root, source, &mut resolved, &mut walk)
            {
                Ok(Some(meta)) => self.resolved(&mut resolved, destination, depth, walk, meta),
                Ok(None) => Ok(()),
                Err(error) => Err(error),
            };
            self.plan.link_paths[depth] = resolved;
            return result;
        }
        self.resolved(source, destination, depth, walk, meta)
    }

    fn seed_link(
        &mut self,
        seed_root: &Path,
        source: &Path,
        destination: &mut PathBuf,
        depth: usize,
    ) -> Result<(), MarketplaceError> {
        if self.plan.link_paths.len() <= depth {
            self.plan.link_paths.resize_with(depth + 1, PathBuf::new);
        }
        let mut resolved = std::mem::take(&mut self.plan.link_paths[depth]);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let canonical = {
            let mut buffer = [0; 4096];
            crate::tree::unix::canonical(source, &mut buffer).map(|path| {
                resolved.clear();
                resolved.push(path);
            })
        };
        #[cfg(windows)]
        let canonical = windows_fs::canonical(source, &mut resolved);
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        let canonical = source.canonicalize().map(|path| resolved = path);
        let result = match canonical {
            Ok(()) if resolved.starts_with(seed_root) || seed_root.starts_with(&resolved) => {
                Err(MarketplaceError::Unsupported)
            }
            Ok(()) => symlink_metadata(&resolved)
                .map_err(MarketplaceError::Io)
                .and_then(|meta| {
                    self.resolved(&mut resolved, destination, depth, LinkWalk::default(), meta)
                }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        };
        self.plan.link_paths[depth] = resolved;
        result
    }

    fn resolved(
        &mut self,
        source: &mut PathBuf,
        destination: &mut PathBuf,
        depth: usize,
        walk: LinkWalk,
        meta: Metadata,
    ) -> Result<(), MarketplaceError> {
        use MarketplaceError::Unsupported;
        if meta.is_file() {
            let mode = if self.seed_destination.is_some() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    meta.mode() & 0o777 | 0o600
                }
                #[cfg(windows)]
                {
                    0o666
                }
                #[cfg(not(any(unix, windows)))]
                return Err(Unsupported);
            } else {
                copy_mode(source, &meta)?
            };
            self.plan.add(source, destination, Some(mode));
            return Ok(());
        }
        if !meta.is_dir() {
            return Err(Unsupported);
        }
        #[cfg(any(unix, windows))]
        if self.follow_links || self.seed_destination.is_some() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let identity = (meta.dev(), meta.ino());
                self.plan.ancestors.truncate(depth);
                if self.plan.ancestors.contains(&identity) {
                    return self.cycle();
                }
                self.plan.ancestors.push(identity);
            }
            #[cfg(windows)]
            {
                // Canonical Windows paths normalize directory case and short names.
                if self.plan.ancestors.len() <= depth {
                    self.plan.ancestors.resize_with(depth + 1, PathBuf::new);
                }
                let (parents, remaining) = self.plan.ancestors.split_at_mut(depth);
                let canonical = &mut remaining[0];
                windows_fs::canonical(source, canonical).map_err(|_| Unsupported)?;
                if self.follow_links && !canonical.starts_with(self.root) {
                    return Err(Unsupported);
                }
                if parents.contains(canonical) {
                    return self.cycle();
                }
            }
        }
        self.plan.add(source, destination, None);
        if depth >= 64 {
            // Close the directory before descending into unusually deep trees.
            let names = std::fs::read_dir(source.as_path())?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            for name in &names {
                self.child(source, destination, name, depth, walk)?;
            }
        } else {
            let mut directory = Directory::open(source)?;
            while let Some(name) = directory.next_name()? {
                self.child(source, destination, name, depth, walk)?;
            }
        }
        Ok(())
    }

    fn child(
        &mut self,
        source: &mut PathBuf,
        destination: &mut PathBuf,
        name: &OsStr,
        depth: usize,
        walk: LinkWalk,
    ) -> Result<(), MarketplaceError> {
        if cfg!(windows) && self.follow_links && !windows_name(name) {
            return Err(MarketplaceError::Unsupported);
        }
        push_component(source, name);
        push_component(destination, name);
        let result = self.entry(source, destination, depth + 1, walk);
        source.pop();
        destination.pop();
        result
    }

    fn cycle(&self) -> Result<(), MarketplaceError> {
        if self.seed_destination.is_some() {
            Err(io::Error::new(io::ErrorKind::InvalidData, "cyclic configuration seed").into())
        } else {
            Ok(())
        }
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

    fn apply(&self, seed: bool) -> Result<(), MarketplaceError> {
        #[cfg(not(windows))]
        let _ = seed;
        for entry in &self.entries[..self.used] {
            let result = if let Some(mode) = entry.file_mode {
                #[cfg(windows)]
                if seed {
                    // Seed files use normal OS permissions, independent of package executable records.
                    let mut input = windows_fs::open_read(&entry.source)?;
                    let mut output = windows_fs::create_file(&entry.destination, true)?;
                    io::copy(&mut input, &mut output)?;
                    continue;
                }
                copy_package_file(&entry.source, &entry.destination, mode, true)
            } else {
                match create_directory(&entry.destination) {
                    Err(error)
                        if error.kind() == io::ErrorKind::AlreadyExists
                            && symlink_metadata(&entry.destination)
                                .is_ok_and(|meta| meta.is_dir()) =>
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

#[cfg(windows)]
use windows_fs::push_component;

#[cfg(not(windows))]
fn push_component(path: &mut PathBuf, name: &OsStr) {
    path.push(name);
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
    windows,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
struct Directory {
    entries: std::fs::ReadDir,
    name: std::ffi::OsString,
}

#[cfg(not(any(
    windows,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            entries: std::fs::read_dir(path)?,
            name: std::ffi::OsString::new(),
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

#[derive(Default)]
struct LinkScratch {
    names: Vec<u8>,
    pending: Vec<Range<usize>>,
}

impl LinkScratch {
    fn push(&mut self, name: &OsStr) {
        let start = self.names.len();
        self.names.extend_from_slice(name.as_encoded_bytes());
        self.pending.push(start..self.names.len());
    }

    // Check each component so links cannot leave the catalog and return through another link.
    fn resolve(
        &mut self,
        root: &Path,
        source: &Path,
        directory: &mut PathBuf,
        walk: &mut LinkWalk,
    ) -> Result<Option<Metadata>, MarketplaceError> {
        use MarketplaceError::Unsupported;
        self.names.clear();
        self.pending.clear();
        directory.clear();
        directory.push(source.parent().ok_or(Unsupported)?);
        self.push(source.file_name().ok_or(Unsupported)?);
        while let Some(range) = self.pending.pop() {
            // Every range was copied from a complete OsStr on this platform.
            let name = unsafe { OsStr::from_encoded_bytes_unchecked(&self.names[range]) };
            if name == "." {
                continue;
            }
            if name == ".." {
                if directory == root {
                    return Err(Unsupported);
                }
                directory.pop();
                continue;
            }
            push_component(directory, name);
            let meta = match symlink_metadata(&directory) {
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
                self.push_target(directory)?;
                directory.pop();
            } else if self.pending.is_empty() {
                return Ok(Some(meta));
            } else if !meta.is_dir() {
                return Err(Unsupported);
            }
        }
        Ok(Some(symlink_metadata(directory)?))
    }

    #[cfg(windows)]
    fn push_target(&mut self, path: &Path) -> Result<(), MarketplaceError> {
        windows_fs::with_link_target(path, |target| self.push_target_components(target))
            .map_err(|_| MarketplaceError::Unsupported)?
    }

    #[cfg(not(windows))]
    fn push_target(&mut self, path: &Path) -> Result<(), MarketplaceError> {
        #[cfg(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        let mut buffer = [0; 4096];
        #[cfg(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        let target = {
            use std::os::unix::ffi::OsStrExt;
            Path::new(OsStr::from_bytes(crate::tree::unix::link_target(
                path,
                &mut buffer,
            )?))
        };
        #[cfg(not(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let target = &*fs::read_link(path)?;
        self.push_target_components(target)
    }

    fn push_target_components(&mut self, target: &Path) -> Result<(), MarketplaceError> {
        use MarketplaceError::Unsupported;
        let bytes = target.as_os_str().as_encoded_bytes();
        if bytes.is_empty() {
            return Err(Unsupported);
        }
        if cfg!(windows) {
            if !windows_relative_target(target) {
                return Err(Unsupported);
            }
            // Windows collapses name/.. before opening any component of the target.
            let start = self.pending.len();
            for component in target.components() {
                match component {
                    Component::Normal(name) => self.push(name),
                    Component::ParentDir => {
                        if self.pending.len() > start
                            && self.names[self.pending.last().unwrap().clone()] != *b".."
                        {
                            self.pending.pop();
                        } else {
                            self.push(OsStr::new(".."));
                        }
                    }
                    Component::CurDir => {}
                    _ => return Err(Unsupported),
                }
            }
            self.pending[start..].reverse();
            return Ok(());
        } else if bytes.ends_with(b"/") || bytes.ends_with(b"/.") {
            // Path components discard terminal separators that require a directory.
            self.push(OsStr::new("."));
        }
        for component in target.components().rev() {
            match component {
                Component::Normal(name) => self.push(name),
                Component::ParentDir => self.push(OsStr::new("..")),
                Component::CurDir => {}
                _ => return Err(Unsupported),
            }
        }
        Ok(())
    }
}

fn windows_relative_target(target: &Path) -> bool {
    for component in target.components() {
        match component {
            Component::Normal(name) if windows_name(name) => (),
            Component::CurDir | Component::ParentDir => (),
            _ => return false,
        }
    }
    true
}

fn windows_name(name: &std::ffi::OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    if bytes.is_empty()
        || bytes.iter().any(|byte| {
            matches!(
                byte,
                0..=31 | b':' | b'?' | b'"' | b'*' | b'<' | b'>' | b'|' | b'/' | b'\\'
            )
        })
    {
        return false;
    }
    #[cfg(windows)]
    return !windows_fs::is_dos_device(name);
    #[cfg(not(windows))]
    {
        let stem = bytes
            .split(|&byte| matches!(byte, b'.' | b' '))
            .next()
            .unwrap_or_default();
        ![b"CON", b"PRN", b"AUX", b"NUL"]
            .iter()
            .any(|reserved| stem.eq_ignore_ascii_case(*reserved))
            && !(stem.len() == 4
                && stem[3].is_ascii_digit()
                && (stem[..3].eq_ignore_ascii_case(b"COM")
                    || stem[..3].eq_ignore_ascii_case(b"LPT")))
    }
}

#[cfg(all(test, windows))]
#[test]
fn windows_links_require_plain_relative_components() {
    for path in [
        r"..\assets\readme.txt",
        r".\assets\",
        r"assets\.",
        r"docs\my notes.txt",
        r"missing\..\assets",
        r"assets\café (logo).svg",
        r"dir.\file",
    ] {
        assert!(windows_relative_target(Path::new(path)), "{path}");
    }
    for path in [
        r"C:assets",
        r"C:\assets",
        r"\assets",
        r"\\?\C:\assets",
        r"note.txt:stream",
        r"CoM1",
    ] {
        assert!(!windows_relative_target(Path::new(path)), "{path}");
    }
}

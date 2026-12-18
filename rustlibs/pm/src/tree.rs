use crate::sha256::Sha256;
#[cfg(windows)]
use crate::windows_fs::{self, Metadata};
#[cfg(not(windows))]
use std::fs::{self, Metadata};
use std::{
    cell::RefCell,
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
};

#[cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[path = "tree_unix.rs"]
pub(crate) mod unix;

pub(crate) const PREFIX: &[u8; 15] = b"sha256-tree-v2:";
pub type Digest = [u8; PREFIX.len() + 64];

// Files are already sorted by bytewise relative path, as in Go's TreeFilesDigest.
pub struct TreeFile<'a> {
    pub path: &'a [u8],
    pub executable: bool,
    pub data: &'a [u8],
}

pub fn tree_files_digest(files: &[TreeFile<'_>]) -> Digest {
    let mut hash = Sha256::new();
    for file in files {
        header(
            &mut hash,
            file_kind(file.executable),
            file.path,
            file.data.len() as u64,
        );
        hash.update(file.data);
    }
    finish(hash)
}

// Keep capacity per calling thread across short-lived ABI handles.
thread_local! {
    static SCRATCH: RefCell<TreeScratch> = RefCell::new(TreeScratch::default());
}

pub(crate) fn with_scratch<T>(
    run: impl FnOnce(&mut TreeScratch) -> io::Result<T>,
) -> io::Result<T> {
    SCRATCH
        .try_with(|scratch| {
            let mut scratch = scratch.try_borrow_mut().map_err(io::Error::other)?;
            let result = run(&mut scratch);
            scratch.reset_listing();
            const RETAIN_BYTES: usize = 128 * 1024;
            let mut retained = scratch.records.capacity() * std::mem::size_of::<Record>();
            for record in &scratch.records {
                retained += record.path.capacity();
            }
            if retained > RETAIN_BYTES {
                scratch.records = Vec::new();
            }
            if scratch.paths.capacity() > RETAIN_BYTES {
                scratch.paths = Vec::new();
            }
            result
        })
        .map_err(io::Error::other)?
}

#[derive(Default)]
pub(crate) struct TreeScratch {
    records: Vec<Record>,
    active: usize,
    paths: Vec<u8>,
    read: Vec<u8>,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    inventory: crate::package_inventory::Scratch,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    snapshot_fields: String,
    #[cfg(windows)]
    walk_path: PathBuf,
    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    walker: unix::WalkScratch,
    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    open_path: PathBuf,
}

#[derive(Default)]
struct Record {
    relative: Range<usize>,
    path: PathBuf,
    kind: u8,
    len: u64,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    snapshot: SnapshotMetadata,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[derive(Default)]
struct SnapshotMetadata {
    mode: u32,
    kind: &'static str,
    mtime: i64,
    ino: u64,
    ctime: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Listing {
    Digest,
    StageFiles,
    Inventory,
    Snapshot,
}

impl TreeScratch {
    fn reset_listing(&mut self) {
        for record in &mut self.records[..self.active] {
            record.path.clear();
        }
        self.active = 0;
        self.paths.clear();
    }

    fn record(
        &mut self,
        root: &Path,
        path: &Path,
        name: Option<&std::ffi::OsStr>,
        kind: u8,
        meta: &Metadata,
    ) {
        if self.active == self.records.len() {
            self.records.push(Record::default());
        }
        let record = &mut self.records[self.active];
        self.active += 1;
        let start = self.paths.len();
        if let Some(name) = name {
            record.path.push(path);
            record.path.push(name);
            append_relative(&mut self.paths, root, &record.path);
        } else {
            #[cfg(windows)]
            record.path.push(path);
            append_relative(&mut self.paths, root, path);
        }
        record.relative = start..self.paths.len();
        record.kind = kind;
        record.len = meta.len();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use std::os::unix::fs::MetadataExt;
            let nanos = |seconds: i64, subseconds: i64| {
                seconds.wrapping_mul(1_000_000_000).wrapping_add(subseconds)
            };
            record.snapshot = SnapshotMetadata {
                mode: meta.mode(),
                kind: unix_mode_type(meta),
                mtime: nanos(meta.mtime(), meta.mtime_nsec()),
                ctime: nanos(meta.ctime(), meta.ctime_nsec()),
                ino: meta.ino(),
            };
        }
        #[cfg(windows)]
        {
            record.snapshot = SnapshotMetadata {
                mode: meta.permissions() | if kind == b'x' { 0o111 } else { 0 },
                kind: meta.mode_type(),
                mtime: meta.mtime(),
                ino: 0,
                ctime: 0,
            };
        }
    }

    fn sort_records(&mut self) {
        self.records[..self.active].sort_unstable_by(|a, b| {
            self.paths[a.relative.clone()].cmp(&self.paths[b.relative.clone()])
        });
    }

    #[cfg(not(windows))]
    fn list(&mut self, root: &Path, purpose: Listing) -> io::Result<()> {
        let metadata = fs::symlink_metadata(root)?;
        if !metadata.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        walk(root, purpose, &mut |dir, entry, meta, kind| {
            self.record(root, dir, Some(&entry.file_name()), kind, &meta);
            Ok(())
        })?;
        self.sort_records();
        Ok(())
    }

    #[cfg(windows)]
    fn list(&mut self, root: &Path, purpose: Listing) -> io::Result<()> {
        let metadata = windows_fs::symlink_metadata(root)?;
        if purpose == Listing::StageFiles && metadata.is_reparse() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        if !metadata.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut path = std::mem::take(&mut self.walk_path);
        path.clear();
        path.push(root);
        let result = walk_windows(&mut path, purpose, &mut |path, meta, kind| {
            self.record(root, path, None, kind, &meta);
        });
        self.walk_path = path;
        result?;
        self.sort_records();
        Ok(())
    }

    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    fn list_fast(&mut self, root: &Path, purpose: Listing) -> io::Result<()> {
        if !fs::symlink_metadata(root)?.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut walker = std::mem::take(&mut self.walker);
        let outcome = walker.walk(root, |path, meta| {
            let kind = metadata_kind(&meta, purpose)?;
            self.record(root, path, None, kind, &meta);
            Ok(())
        });
        self.walker = walker;
        match outcome {
            Ok(()) => {
                self.sort_records();
                Ok(())
            }
            Err(err) if err.kind() == io::ErrorKind::Unsupported => {
                self.reset_listing();
                self.list(root, purpose)
            }
            Err(err) => Err(err),
        }
    }

    pub fn stage_files(&mut self, root: &Path) -> io::Result<Vec<u8>> {
        #[cfg(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.list_fast(root, Listing::StageFiles)?;
        #[cfg(not(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        self.list(root, Listing::StageFiles)?;
        let mut files = crate::output::VARIABLE.with(ap_abi::output::Output::take);
        for record in &self.records[..self.active] {
            files.extend_from_slice(&self.paths[record.relative.clone()]);
            files.push(0);
        }
        Ok(files)
    }

    pub fn digest(&mut self, root: &Path) -> io::Result<Digest> {
        #[cfg(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        self.list_fast(root, Listing::Digest)?;
        #[cfg(not(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        self.list(root, Listing::Digest)?;
        self.read.resize(32 * 1024, 0);
        let mut hash = Sha256::new();
        for record in &self.records[..self.active] {
            let relative = &self.paths[record.relative.clone()];
            #[cfg(any(
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            let path = if record.path.as_os_str().is_empty() {
                use std::os::unix::ffi::OsStrExt;
                self.open_path.clear();
                self.open_path.push(root);
                self.open_path.push(std::ffi::OsStr::from_bytes(relative));
                &self.open_path
            } else {
                &record.path
            };
            #[cfg(windows)]
            let path = &record.path;
            if record.kind == b'l' {
                #[cfg(windows)]
                {
                    windows_fs::with_link_target(path, |target| {
                        let target = target.as_os_str().as_encoded_bytes();
                        header(&mut hash, b'l', relative, target.len() as u64);
                        hash.update(target);
                    })?;
                    continue;
                }
                #[cfg(not(windows))]
                {
                    #[cfg(any(
                        target_os = "macos",
                        all(
                            target_os = "linux",
                            any(target_arch = "x86_64", target_arch = "aarch64")
                        )
                    ))]
                    let target = unix::link_target(path, &mut self.read)?;
                    #[cfg(not(any(
                        target_os = "macos",
                        all(
                            target_os = "linux",
                            any(target_arch = "x86_64", target_arch = "aarch64")
                        )
                    )))]
                    let target = fs::read_link(&record.path)?;
                    #[cfg(not(any(
                        target_os = "macos",
                        all(
                            target_os = "linux",
                            any(target_arch = "x86_64", target_arch = "aarch64")
                        )
                    )))]
                    let target = target.as_os_str().as_encoded_bytes();
                    header(&mut hash, b'l', relative, target.len() as u64);
                    hash.update(target);
                    continue;
                }
            }
            #[cfg(any(
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            let mut file = unix::open_regular(path)?;
            #[cfg(windows)]
            let mut file = windows_fs::open_read(path)?;
            #[cfg(not(any(
                windows,
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )))]
            let mut file = fs::File::open(&record.path)?;
            header(&mut hash, record.kind, relative, record.len);
            let mut remaining = record.len;
            while remaining != 0 {
                let count = remaining.min(self.read.len() as u64) as usize;
                file.read_exact(&mut self.read[..count])?;
                hash.update(&self.read[..count]);
                remaining -= count as u64;
            }
            if file.read(&mut self.read[..1])? != 0 {
                return Err(io::Error::other("file grew while hashing"));
            }
        }
        Ok(finish(hash))
    }
}

#[cfg(not(windows))]
fn walk(
    dir: &Path,
    purpose: Listing,
    visit: &mut impl FnMut(&Path, fs::DirEntry, fs::Metadata, u8) -> io::Result<()>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_dir() {
            walk(&entry.path(), purpose, visit)?;
            continue;
        }
        let kind = metadata_kind(&meta, purpose)?;
        visit(dir, entry, meta, kind)?;
    }
    Ok(())
}

#[cfg(windows)]
fn walk_windows(
    path: &mut PathBuf,
    purpose: Listing,
    visit: &mut impl FnMut(&Path, Metadata, u8),
) -> io::Result<()> {
    let mut directory = windows_fs::Directory::open(path)?;
    while let Some((name, meta)) = directory.next_entry()? {
        if purpose == Listing::StageFiles && (meta.is_reparse() || name.to_str().is_none()) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        windows_fs::push_component(path, name);
        if meta.is_dir() {
            walk_windows(path, purpose, visit)?;
        } else {
            let kind = if purpose == Listing::Snapshot && !meta.mode_type().is_empty() {
                b'l'
            } else if (purpose != Listing::Inventory && meta.is_symlink())
                || purpose == Listing::Inventory && meta.mode_type() == "L"
            {
                b'l'
            } else {
                file_kind(!matches!(purpose, Listing::StageFiles | Listing::Inventory)
                    && windows_fs::executable(path)?)
            };
            visit(path, meta, kind);
        }
        path.pop();
    }
    Ok(())
}

#[cfg(not(windows))]
fn metadata_kind(meta: &fs::Metadata, purpose: Listing) -> io::Result<u8> {
    if purpose == Listing::StageFiles && !meta.is_file() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    if meta.file_type().is_symlink() {
        return Ok(b'l');
    }
    if !meta.is_file() {
        return if matches!(purpose, Listing::Snapshot | Listing::Inventory) {
            Ok(b'?')
        } else {
            Err(io::ErrorKind::InvalidData.into())
        };
    }
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = false;
    Ok(file_kind(executable))
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
impl TreeScratch {
    pub(crate) fn package_inventory(&mut self, root: &Path, plugin: bool) -> io::Result<Vec<u8>> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.list_fast(root, Listing::Inventory)?;
        #[cfg(windows)]
        self.list(root, Listing::Inventory)?;

        self.records[..self.active].sort_unstable_by(|a, b| {
            self.paths[a.relative.clone()].split(|&byte| byte == b'/')
                .cmp(self.paths[b.relative.clone()].split(|&byte| byte == b'/'))
        });
        let mut output = crate::output::VARIABLE.with(ap_abi::output::Output::take);
        for record in &self.records[..self.active] {
            let relative = &self.paths[record.relative.clone()];
            if record.kind != b'l' {
                crate::package_inventory::file(&mut output, relative, relative);
            } else if !plugin || crate::package_inventory::under_component(relative) {
                #[cfg(windows)]
                self.inventory.follow(root, &record.path, relative, &mut output)?;
                #[cfg(not(windows))]
                self.inventory.follow_relative(root, relative, &mut output)?;
            }
        }
        Ok(output)
    }

    pub(crate) fn package_follow(&mut self, root: &Path, source: &Path, virtual_path: &[u8]) -> io::Result<Vec<u8>> {
        let mut output = crate::output::VARIABLE.with(ap_abi::output::Output::take);
        self.inventory.follow(root, source, virtual_path, &mut output)?;
        Ok(output)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn unix_mode_type(meta: &fs::Metadata) -> &'static str {
    use std::os::unix::fs::FileTypeExt;
    let kind = meta.file_type();
    if kind.is_file() {
        ""
    } else if kind.is_symlink() {
        "L"
    } else if kind.is_dir() {
        "d"
    } else if kind.is_fifo() {
        "p"
    } else if kind.is_socket() {
        "S"
    } else if kind.is_block_device() {
        "D"
    } else if kind.is_char_device() {
        "Dc"
    } else {
        "?"
    }
}

pub(crate) fn append_relative(output: &mut Vec<u8>, root: &Path, path: &Path) {
    let start = output.len();
    for component in path.strip_prefix(root).unwrap().components() {
        if output.len() != start {
            output.push(b'/');
        }
        output.extend_from_slice(component.as_os_str().as_encoded_bytes());
    }
}

// Matches the package metadata fingerprint, including platform-specific modes.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
impl TreeScratch {
    pub(crate) fn stage_snapshot(
        &mut self,
        root: &Path,
        metadata_only_ok: bool,
    ) -> io::Result<Vec<u8>> {
        use std::fmt::Write;

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.list_fast(root, Listing::Snapshot)?;
        #[cfg(windows)]
        self.list(root, Listing::Snapshot)?;
        let regular = self.records[..self.active]
            .iter()
            .all(|record| record.snapshot.kind.is_empty());
        if !regular && !metadata_only_ok {
            return Err(io::ErrorKind::Unsupported.into());
        }
        // WalkDir orders siblings by component, then visits each directory's subtree.
        self.records[..self.active].sort_unstable_by(|a, b| {
            self.paths[a.relative.clone()]
                .split(|&byte| byte == b'/')
                .cmp(self.paths[b.relative.clone()].split(|&byte| byte == b'/'))
        });
        let mut hash = Sha256::new();
        let fields = &mut self.snapshot_fields;
        for record in &self.records[..self.active] {
            hash.update(&self.paths[record.relative.clone()]);
            hash.update(b"\0");
            fields.clear();
            let SnapshotMetadata {
                mode,
                kind,
                mtime,
                ino,
                ctime,
            } = record.snapshot;
            fields.push_str(kind);
            for (mask, letter) in [(0o4000, 'u'), (0o2000, 'g'), (0o1000, 't')] {
                if mode & mask != 0 {
                    fields.push(letter);
                }
            }
            if fields.is_empty() {
                fields.push('-');
            }
            for (index, letter) in "rwxrwxrwx".chars().enumerate() {
                fields.push(if mode & (0o400 >> index) != 0 {
                    letter
                } else {
                    '-'
                });
            }
            write!(fields, "\0{}\0{mtime}\0{ino}\0{ctime}\0", record.len).unwrap();
            hash.update(fields.as_bytes());
        }
        let mut output = crate::output::VARIABLE.with(ap_abi::output::Output::take);
        output.extend_from_slice(&hash.hex());
        output.push(0);
        // The metadata reads links without following them. The host still resolves
        // declared component paths and contained links when it has no regular listing.
        if regular {
            self.sort_records();
            for record in &self.records[..self.active] {
                output.extend_from_slice(&self.paths[record.relative.clone()]);
                output.push(0);
            }
        }
        Ok(output)
    }
}

fn file_kind(executable: bool) -> u8 {
    if executable {
        b'x'
    } else {
        b'f'
    }
}

fn header(hash: &mut Sha256, kind: u8, path: &[u8], mut len: u64) {
    let mut decimal = [0; 21];
    let mut start = decimal.len() - 1;
    loop {
        start -= 1;
        decimal[start] = b'0' + (len % 10) as u8;
        len /= 10;
        if len == 0 {
            break;
        }
    }
    hash.update(&[kind, 0]);
    hash.update(path);
    hash.update(&[0]);
    hash.update(&decimal[start..]);
}

fn finish(hash: Sha256) -> Digest {
    let mut digest = [0; PREFIX.len() + 64];
    digest[..PREFIX.len()].copy_from_slice(PREFIX);
    digest[PREFIX.len()..].copy_from_slice(&hash.hex());
    digest
}

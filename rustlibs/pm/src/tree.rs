use crate::sha256::Sha256;
use std::{
    cell::RefCell,
    fs,
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
};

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
            scratch.records.clear();
            scratch.paths.clear();
            const RETAIN_BYTES: usize = 128 * 1024;
            if scratch.records.capacity() > RETAIN_BYTES / std::mem::size_of::<Record>() {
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
    paths: Vec<u8>,
    read: Vec<u8>,
}

struct Record {
    relative: Range<usize>,
    path: PathBuf,
    kind: u8,
    len: u64,
}

impl TreeScratch {
    fn list(&mut self, root: &Path) -> io::Result<()> {
        if !fs::symlink_metadata(root)?.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        walk(root, &mut |path, meta, kind| {
            let start = self.paths.len();
            append_relative(&mut self.paths, root, &path);
            self.records.push(Record {
                relative: start..self.paths.len(),
                path,
                kind,
                len: meta.len(),
            });
            Ok(())
        })?;
        self.records.sort_unstable_by(|a, b| {
            self.paths[a.relative.clone()].cmp(&self.paths[b.relative.clone()])
        });
        Ok(())
    }

    pub fn stage_files(&mut self, root: &Path) -> io::Result<Vec<u8>> {
        self.list(root)?;
        let mut files = Vec::new();
        for record in &self.records {
            if record.kind == b'l' {
                return Err(io::ErrorKind::Unsupported.into());
            }
            files.extend_from_slice(&self.paths[record.relative.clone()]);
            files.push(0);
        }
        Ok(files)
    }

    pub fn digest(&mut self, root: &Path) -> io::Result<Digest> {
        self.list(root)?;
        self.read.resize(32 * 1024, 0);
        let mut hash = Sha256::new();
        for record in &self.records {
            let relative = &self.paths[record.relative.clone()];
            if record.kind == b'l' {
                let target = fs::read_link(&record.path)?;
                let target = target.as_os_str().as_encoded_bytes();
                header(&mut hash, b'l', relative, target.len() as u64);
                hash.update(target);
                continue;
            }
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

fn walk(
    dir: &Path,
    visit: &mut impl FnMut(PathBuf, fs::Metadata, u8) -> io::Result<()>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let path = entry.path();
        if meta.is_dir() {
            walk(&path, visit)?;
            continue;
        }
        let kind = if meta.file_type().is_symlink() {
            b'l'
        } else if meta.is_file() {
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o111 != 0
            };
            #[cfg(windows)]
            let executable = windows_executable(&path)?;
            #[cfg(not(any(unix, windows)))]
            let executable = false;
            file_kind(executable)
        } else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        visit(path, meta, kind)?;
    }
    Ok(())
}

#[cfg(windows)]
fn windows_executable(path: &Path) -> io::Result<bool> {
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":agentpack-executable:$DATA");
    let mut file = match fs::File::open(stream) {
        Ok(file) => file,
        Err(err)
            if err.kind() == io::ErrorKind::NotFound
                || matches!(err.raw_os_error(), Some(50 | 123)) =>
        {
            return Ok(false)
        }
        Err(err) => return Err(err),
    };
    let mut value = [0; 2];
    if file.read(&mut value)? != 1 || value[0] != b'x' || file.read(&mut value[..1])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(true)
}

fn append_relative(output: &mut Vec<u8>, root: &Path, path: &Path) {
    let start = output.len();
    for component in path.strip_prefix(root).unwrap().components() {
        if output.len() != start {
            output.push(b'/');
        }
        output.extend_from_slice(component.as_os_str().as_encoded_bytes());
    }
}

// Mirrors paths.TreeMetadata on Linux. Symlinks and special files use the
// existing Go walk so package link discovery and diagnostics stay together.
#[cfg(target_os = "linux")]
pub(crate) fn stage_snapshot(root: &Path) -> io::Result<Vec<u8>> {
    use std::{fmt::Write, os::linux::fs::MetadataExt};

    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut records = Vec::new();
    walk(root, &mut |path, meta, _| {
        if !meta.is_file() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let mut relative = Vec::new();
        append_relative(&mut relative, root, &path);
        records.push((relative, meta));
        Ok(())
    })?;
    // WalkDir orders siblings by component, then visits each directory's subtree.
    records.sort_unstable_by(|a, b| {
        a.0.split(|&byte| byte == b'/')
            .cmp(b.0.split(|&byte| byte == b'/'))
    });
    let nanos = |seconds: i64, subseconds: i64| {
        seconds.wrapping_mul(1_000_000_000).wrapping_add(subseconds)
    };
    let mut hash = Sha256::new();
    let mut fields = String::new();
    for (relative, meta) in &records {
        hash.update(relative);
        hash.update(b"\0");
        fields.clear();
        let mode = meta.st_mode();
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
        write!(
            fields,
            "\0{}\0{}\0{}\0{}\0",
            meta.st_size(),
            nanos(meta.st_mtime(), meta.st_mtime_nsec()),
            meta.st_ino(),
            nanos(meta.st_ctime(), meta.st_ctime_nsec())
        )
        .unwrap();
        hash.update(fields.as_bytes());
    }
    let mut output = hash.hex().to_vec();
    output.push(0);
    records.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (relative, _) in records {
        output.extend_from_slice(&relative);
        output.push(0);
    }
    Ok(output)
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

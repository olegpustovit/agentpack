use crate::sha256::Sha256;
use std::{
    fs,
    io::{self, Read},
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

#[derive(Default)]
pub(crate) struct TreeScratch {
    records: Vec<Record>,
    read: Vec<u8>,
}

struct Record {
    relative: Vec<u8>,
    path: PathBuf,
    kind: u8,
    len: u64,
}

impl TreeScratch {
    fn list(&mut self, root: &Path) -> io::Result<()> {
        if !fs::symlink_metadata(root)?.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.records.clear();
        walk(root, root, &mut |record, _| {
            self.records.push(record);
            Ok(())
        })?;
        self.records
            .sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
        Ok(())
    }

    pub fn stage_files(&mut self, root: &Path) -> io::Result<Vec<u8>> {
        self.list(root)?;
        let mut files = Vec::new();
        for record in &self.records {
            if record.kind == b'l' {
                return Err(io::ErrorKind::Unsupported.into());
            }
            files.extend_from_slice(&record.relative);
            files.push(0);
        }
        Ok(files)
    }

    pub fn digest(&mut self, root: &Path) -> io::Result<Digest> {
        self.list(root)?;
        self.read.resize(32 * 1024, 0);
        let mut hash = Sha256::new();
        for record in &self.records {
            if record.kind == b'l' {
                let target = fs::read_link(&record.path)?;
                let target = target.as_os_str().as_encoded_bytes();
                header(&mut hash, b'l', &record.relative, target.len() as u64);
                hash.update(target);
                continue;
            }
            let mut file = fs::File::open(&record.path)?;
            header(&mut hash, record.kind, &record.relative, record.len);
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
    root: &Path,
    dir: &Path,
    visit: &mut impl FnMut(Record, fs::Metadata) -> io::Result<()>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let path = entry.path();
        if meta.is_dir() {
            walk(root, &path, visit)?;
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
            #[cfg(not(unix))]
            let executable = false;
            file_kind(executable)
        } else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let mut relative = Vec::new();
        for component in path.strip_prefix(root).unwrap().components() {
            if !relative.is_empty() {
                relative.push(b'/');
            }
            relative.extend_from_slice(component.as_os_str().as_encoded_bytes());
        }
        visit(
            Record {
                relative,
                path,
                kind,
                len: meta.len(),
            },
            meta,
        )?;
    }
    Ok(())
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
    walk(root, root, &mut |record, meta| {
        if !meta.is_file() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        records.push((record.relative, meta));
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

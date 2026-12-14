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
        walk(root, root, &mut self.records)?;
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

fn walk(root: &Path, dir: &Path, records: &mut Vec<Record>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let path = entry.path();
        if meta.is_dir() {
            walk(root, &path, records)?;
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
        records.push(Record {
            relative,
            path,
            kind,
            len: meta.len(),
        });
    }
    Ok(())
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

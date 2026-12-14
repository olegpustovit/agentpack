use std::{
    ffi::{c_char, c_int, c_long, OsStr},
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::Path,
};

// Linux UAPI syscall numbers and open flags for the two release architectures.
#[cfg(target_arch = "x86_64")]
const GETDENTS64: c_long = 217;
#[cfg(target_arch = "aarch64")]
const GETDENTS64: c_long = 61;
#[cfg(target_arch = "x86_64")]
const DIRECTORY: c_int = 1 << 16;
#[cfg(target_arch = "aarch64")]
const DIRECTORY: c_int = 1 << 14;
const NOFOLLOW: c_int = DIRECTORY << 1;
const NONBLOCK: c_int = 1 << 11;
const DIR_BUFFER: usize = 4096;
const MAX_FAST_DEPTH: usize = 32;

extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn readlink(path: *const c_char, buffer: *mut c_char, size: usize) -> isize;
}

#[derive(Default)]
pub(super) struct WalkScratch {
    buffers: Vec<[u8; DIR_BUFFER]>,
    path: Vec<u8>,
}

impl WalkScratch {
    pub(super) fn walk(
        &mut self,
        root: &Path,
        mut visit: impl FnMut(&Path, Metadata) -> io::Result<()>,
    ) -> io::Result<()> {
        self.path.clear();
        self.path.extend_from_slice(root.as_os_str().as_bytes());
        let result = self.directory(0, &mut visit);
        self.path.clear();
        if self.path.capacity() > DIR_BUFFER * 2 {
            self.path = Vec::new();
        }
        result
    }

    fn directory(
        &mut self,
        depth: usize,
        visit: &mut impl FnMut(&Path, Metadata) -> io::Result<()>,
    ) -> io::Result<()> {
        if depth == MAX_FAST_DEPTH {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(DIRECTORY | NOFOLLOW)
            .open(Path::new(OsStr::from_bytes(&self.path)))?;
        if self.buffers.len() == depth {
            self.buffers.push([0; DIR_BUFFER]);
        }
        let parent_len = self.path.len();
        loop {
            let end = read_dirents(&dir, &mut self.buffers[depth])?;
            if end == 0 {
                return Ok(());
            }
            let mut offset = 0;
            while offset < end {
                let (length, name) = dirent(&self.buffers[depth][offset..end])?;
                offset += length;
                if name == b"." || name == b".." {
                    continue;
                }
                if !self.path.ends_with(b"/") {
                    self.path.push(b'/');
                }
                self.path.extend_from_slice(name);
                let path = Path::new(OsStr::from_bytes(&self.path));
                let meta = fs::symlink_metadata(path)?;
                if meta.is_dir() {
                    self.directory(depth + 1, visit)?;
                } else {
                    visit(path, meta)?;
                }
                self.path.truncate(parent_len);
            }
        }
    }
}

fn read_dirents(dir: &File, buffer: &mut [u8]) -> io::Result<usize> {
    loop {
        // The kernel writes at most the length of this live mutable byte buffer.
        let size = unsafe {
            syscall(
                GETDENTS64,
                dir.as_raw_fd(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
            )
        };
        if size >= 0 {
            return Ok(size as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn dirent(bytes: &[u8]) -> io::Result<(usize, &[u8])> {
    // linux_dirent64 has a two-byte record size at offset 16 and its name at 19.
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let length = usize::from(u16::from_ne_bytes(
        bytes.get(16..18).ok_or_else(invalid)?.try_into().unwrap(),
    ));
    let name = bytes.get(19..length).ok_or_else(invalid)?;
    let end = name.iter().position(|&b| b == 0).ok_or_else(invalid)?;
    let name = &name[..end];
    if name.is_empty() || name.contains(&b'/') {
        return Err(invalid());
    }
    Ok((length, name))
}

pub(super) fn open_regular(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

pub(super) fn link_target<'a>(path: &Path, buffer: &'a mut [u8]) -> io::Result<&'a [u8]> {
    let raw = path.as_os_str().as_bytes();
    let mut c_path = [0; DIR_BUFFER];
    if raw.len() >= c_path.len() || raw.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    c_path[..raw.len()].copy_from_slice(raw);
    // c_path is NUL-terminated and the output buffer is live and writable.
    let size = unsafe {
        readlink(
            c_path.as_ptr().cast(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    if size < 0 {
        return Err(io::Error::last_os_error());
    }
    if size as usize >= buffer.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(&buffer[..size as usize])
}

#[cfg(test)]
mod tests {
    use super::dirent;

    #[test]
    fn rejects_truncated_dirents_and_keeps_raw_names() {
        let mut bytes = [0; 24];
        bytes[16..18].copy_from_slice(&24u16.to_ne_bytes());
        bytes[19] = 255;
        assert_eq!(dirent(&bytes).unwrap(), (24, &[255][..]));
        assert!(dirent(&bytes[..23]).is_err());
        bytes[19] = b'/';
        assert!(dirent(&bytes).is_err());
        bytes[19..].fill(b'x');
        assert!(dirent(&bytes).is_err());
    }
}

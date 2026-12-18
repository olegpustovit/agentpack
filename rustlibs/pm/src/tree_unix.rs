use std::{
    ffi::{c_char, c_int, c_void, CStr, OsStr},
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::{
        fd::{AsRawFd, IntoRawFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::Path,
};

#[cfg(target_os = "linux")]
use std::ffi::c_long;

// Linux UAPI syscall numbers and open flags for the two release architectures.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const GETDENTS64: c_long = 217;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const GETDENTS64: c_long = 61;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const DIRECTORY: c_int = 1 << 16;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const DIRECTORY: c_int = 1 << 14;
#[cfg(target_os = "linux")]
const NOFOLLOW: c_int = DIRECTORY << 1;
#[cfg(target_os = "linux")]
const NONBLOCK: c_int = 1 << 11;
#[cfg(target_os = "macos")]
const DIRECTORY: c_int = 0x0010_0000;
#[cfg(target_os = "macos")]
const NOFOLLOW: c_int = 0x0100;
#[cfg(target_os = "macos")]
const NONBLOCK: c_int = 0x0004;
const DIR_BUFFER: usize = 4096;
const MAX_FAST_DEPTH: usize = 32;

extern "C" {
    #[cfg(target_os = "linux")]
    fn syscall(number: c_long, ...) -> c_long;
    #[cfg_attr(
        all(target_os = "macos", target_arch = "x86_64"),
        link_name = "fdopendir$INODE64"
    )]
    fn fdopendir(fd: c_int) -> *mut c_void;
    fn closedir(dir: *mut c_void) -> c_int;
    #[cfg_attr(
        all(target_os = "macos", target_arch = "x86_64"),
        link_name = "readdir$INODE64"
    )]
    fn readdir(dir: *mut c_void) -> *const u8;
    #[cfg_attr(target_os = "macos", link_name = "__error")]
    #[cfg_attr(target_os = "linux", link_name = "__errno_location")]
    fn errno_address() -> *mut c_int;
    fn realpath(path: *const c_char, resolved: *mut c_char) -> *mut c_char;
    fn readlink(path: *const c_char, buffer: *mut c_char, size: usize) -> isize;
}

#[derive(Default)]
pub(crate) struct WalkScratch {
    #[cfg(target_os = "linux")]
    buffers: Vec<[u8; DIR_BUFFER]>,
    path: Vec<u8>,
}

impl WalkScratch {
    pub(crate) fn walk(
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

    #[cfg(target_os = "linux")]
    fn directory(
        &mut self,
        depth: usize,
        visit: &mut impl FnMut(&Path, Metadata) -> io::Result<()>,
    ) -> io::Result<()> {
        if depth == MAX_FAST_DEPTH {
            return walk_deep(Path::new(OsStr::from_bytes(&self.path)), visit);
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
    #[cfg(target_os = "macos")]
    fn directory(
        &mut self,
        depth: usize,
        visit: &mut impl FnMut(&Path, Metadata) -> io::Result<()>,
    ) -> io::Result<()> {
        if depth == MAX_FAST_DEPTH {
            return walk_deep(Path::new(OsStr::from_bytes(&self.path)), visit);
        }
        let parent_len = self.path.len();
        let mut directory = Directory::open(Path::new(OsStr::from_bytes(&self.path)))?;
        while let Some(name) = directory.next_name()? {
            if !self.path.ends_with(b"/") {
                self.path.push(b'/');
            }
            self.path.extend_from_slice(name.as_bytes());
            let path = Path::new(OsStr::from_bytes(&self.path));
            let meta = fs::symlink_metadata(path)?;
            if meta.is_dir() {
                self.directory(depth + 1, visit)?;
            } else {
                visit(path, meta)?;
            }
            self.path.truncate(parent_len);
        }
        Ok(())
    }
}

fn walk_deep(
    root: &Path,
    visit: &mut impl FnMut(&Path, Metadata) -> io::Result<()>,
) -> io::Result<()> {
    // Close the directory before descending so deep authored trees fit the descriptor limit.
    let entries = fs::read_dir(root)?.collect::<io::Result<Vec<_>>>()?;
    for entry in entries {
        let meta = entry.metadata()?;
        if meta.is_dir() {
            walk_deep(&entry.path(), visit)?;
        } else {
            visit(&entry.path(), meta)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

pub(crate) fn link_target<'a>(path: &Path, buffer: &'a mut [u8]) -> io::Result<&'a [u8]> {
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

pub(crate) struct Directory(*mut c_void);

impl Directory {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(DIRECTORY | NOFOLLOW)
            .open(path)?;
        // On success, closedir owns the descriptor.
        let dir = unsafe { fdopendir(file.as_raw_fd()) };
        if dir.is_null() {
            return Err(io::Error::last_os_error());
        }
        let _ = file.into_raw_fd();
        Ok(Self(dir))
    }

    pub(crate) fn next_name(&mut self) -> io::Result<Option<&OsStr>> {
        // readdir owns this entry until the next call on this directory.
        #[cfg(target_os = "linux")]
        const NAME: usize = 19;
        #[cfg(target_os = "macos")]
        const NAME: usize = 21;
        loop {
            let entry = unsafe {
                *errno_address() = 0;
                readdir(self.0)
            };
            if entry.is_null() {
                let error = io::Error::last_os_error();
                return if error.raw_os_error() == Some(0) {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
            let name = unsafe { CStr::from_ptr(entry.add(NAME).cast()) }.to_bytes();
            if !matches!(name, b"." | b"..") {
                return Ok(Some(OsStr::from_bytes(name)));
            }
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        unsafe { closedir(self.0) };
    }
}

pub(crate) fn canonical<'a>(
    path: &Path,
    resolved: &'a mut [u8; DIR_BUFFER],
) -> io::Result<&'a Path> {
    let raw = path.as_os_str().as_bytes();
    let mut c_path = [0; DIR_BUFFER];
    if raw.len() >= c_path.len() || raw.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    c_path[..raw.len()].copy_from_slice(raw);
    // DIR_BUFFER covers PATH_MAX on Linux and macOS.
    let result = unsafe { realpath(c_path.as_ptr().cast(), resolved.as_mut_ptr().cast()) };
    if result.is_null() {
        return Err(io::Error::last_os_error());
    }
    let canonical = unsafe { CStr::from_ptr(result) }.to_bytes();
    Ok(Path::new(OsStr::from_bytes(canonical)))
}

#[cfg(all(test, target_os = "linux"))]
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

#[cfg(not(windows))]
use std::ffi::OsStr;
use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(not(windows))]
use crate::tree::unix::Directory;
#[cfg(windows)]
use crate::windows_fs::{push_component, symlink_metadata, Directory, Metadata};
#[cfg(not(windows))]
use std::fs::{symlink_metadata, Metadata};

const MAX_DEPTH: usize = 32;

#[derive(Default)]
pub(crate) struct Scratch {
    root: PathBuf,
    #[cfg(not(windows))]
    source: PathBuf,
    paths: LinkPaths,
    virtual_path: Vec<u8>,
}

#[derive(Default)]
struct LinkPaths {
    resolved: Vec<PathBuf>,
    walk: Vec<PathBuf>,
    #[cfg(not(windows))]
    suffixes: [Vec<u8>; 2],
}

pub(crate) fn file(out: &mut Vec<u8>, virtual_path: &[u8], real: &[u8]) {
    field(out, b'f', virtual_path);
    out.extend_from_slice(real);
    out.push(0);
}

fn field(out: &mut Vec<u8>, kind: u8, path: &[u8]) {
    out.push(kind);
    out.extend_from_slice(path);
    out.push(0);
}

pub(crate) fn under_component(relative: &[u8]) -> bool {
    let mut parts = relative.split(|&byte| byte == b'/');
    let mut part = parts.next();
    if matches!(
        part,
        Some(b".claude" | b".cursor" | b".opencode" | b".agents" | b".grok" | b".omp")
    ) {
        part = parts.next();
    }
    matches!(part, Some(b"skills" | b"commands" | b"agents" | b"rules")) && parts.next().is_some()
}

pub(crate) fn canonical(path: &Path, output: &mut PathBuf) -> io::Result<()> {
    #[cfg(windows)]
    return crate::windows_fs::canonical(path, output);

    #[cfg(not(windows))]
    {
        let mut bytes = [0; 4096];
        let path = crate::tree::unix::canonical(path, &mut bytes)?;
        output.clear();
        output.push(path);
        Ok(())
    }
}

#[cfg(not(windows))]
fn push_component(path: &mut PathBuf, name: &OsStr) {
    path.push(name);
}

fn is_symlink(meta: &Metadata) -> bool {
    #[cfg(windows)]
    return meta.mode_type() == "L";
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

fn is_file(meta: &Metadata) -> bool {
    #[cfg(windows)]
    return meta.is_file() && meta.mode_type().is_empty();
    #[cfg(not(windows))]
    meta.is_file()
}

impl Scratch {
    #[cfg(not(windows))]
    pub(crate) fn follow_relative(
        &mut self,
        root: &Path,
        relative: &[u8],
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let mut source = std::mem::take(&mut self.source);
        source.clear();
        source.push(root);
        source.push(OsStr::from_bytes(relative));
        let result = self.follow(root, &source, relative, out);
        self.source = source;
        result
    }

    pub(crate) fn follow(
        &mut self,
        root: &Path,
        path: &Path,
        virtual_path: &[u8],
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        canonical(root, &mut self.root)?;
        self.virtual_path.clear();
        self.virtual_path.extend_from_slice(virtual_path);
        self.paths
            .target(&self.root, path, &mut self.virtual_path, 0, out);
        const RETAIN_BYTES: usize = 128 * 1024;
        if self
            .paths
            .resolved
            .iter()
            .map(|path| path.capacity())
            .sum::<usize>()
            > RETAIN_BYTES
        {
            self.paths = LinkPaths::default();
        }
        if self.virtual_path.capacity() > RETAIN_BYTES {
            self.virtual_path = Vec::new();
        }
        Ok(())
    }
}

impl LinkPaths {
    fn target(
        &mut self,
        root: &Path,
        path: &Path,
        virtual_path: &mut Vec<u8>,
        depth: usize,
        out: &mut Vec<u8>,
    ) {
        if self.resolved.len() <= depth {
            self.resolved.resize_with(depth + 1, PathBuf::new);
        }
        let resolved = &mut self.resolved[depth];
        let result = canonical(path, resolved);
        #[cfg(not(windows))]
        let result = result.or_else(|error| {
            // Go evaluates up to 255 links. realpath uses the smaller kernel limit.
            if error.raw_os_error() == Some(if cfg!(target_os = "macos") { 62 } else { 40 }) {
                long_link_chain(path, resolved, &mut self.suffixes)
            } else {
                Err(error)
            }
        });
        if result.is_err() {
            field(out, b'm', virtual_path);
        } else if !resolved.starts_with(root) {
            field(out, b'o', virtual_path);
        } else if let Ok(meta) = symlink_metadata(resolved.as_path()) {
            if is_file(&meta) {
                field(out, b'f', virtual_path);
                crate::tree::append_relative(out, root, resolved);
                out.push(0);
            } else if meta.is_dir() {
                self.directory(root, virtual_path, depth, out);
            }
        }
    }

    fn directory(
        &mut self,
        root: &Path,
        virtual_path: &mut Vec<u8>,
        depth: usize,
        out: &mut Vec<u8>,
    ) {
        let resolved = &self.resolved[depth];
        if self.resolved[..depth].contains(resolved) {
            field(out, b'c', virtual_path);
            return;
        }
        if depth == MAX_DEPTH {
            field(out, b'd', virtual_path);
            return;
        }
        let Ok(mut directory) = Directory::open(resolved) else {
            return;
        };
        if self.walk.len() <= depth {
            self.walk.resize_with(depth + 1, PathBuf::new);
        }
        let mut path = std::mem::take(&mut self.walk[depth]);
        path.clear();
        path.push(resolved);
        let virtual_len = virtual_path.len();
        while let Ok(Some(name)) = directory.next_name() {
            if name == ".git" {
                continue;
            }
            push_component(&mut path, name);
            virtual_path.push(b'/');
            virtual_path.extend_from_slice(name.as_encoded_bytes());
            match symlink_metadata(&path) {
                Ok(meta) if is_symlink(&meta) || meta.is_dir() => {
                    self.target(root, &path, virtual_path, depth + 1, out);
                }
                Ok(meta) if is_file(&meta) => {
                    field(out, b'f', virtual_path);
                    crate::tree::append_relative(out, root, &path);
                    out.push(0);
                }
                _ => {}
            }
            virtual_path.truncate(virtual_len);
            path.pop();
        }
        self.walk[depth] = path;
    }
}

#[cfg(not(windows))]
fn long_link_chain(
    path: &Path,
    resolved: &mut PathBuf,
    scratch: &mut [Vec<u8>; 2],
) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let [pending, next] = scratch;
    pending.clear();
    pending.extend_from_slice(path.as_os_str().as_bytes());
    resolved.clear();
    if path.is_absolute() {
        resolved.push("/");
    } else {
        resolved.push(std::env::current_dir()?);
    }
    let mut links = 0;
    let mut target = [0; 4096];
    let mut rest = pending.as_slice();
    while !rest.is_empty() {
        let end = rest.iter().position(|&b| b == b'/').unwrap_or(rest.len());
        let (part, tail) = rest.split_at(end);
        rest = tail.strip_prefix(b"/").unwrap_or(tail);
        match part {
            b"" | b"." => continue,
            b".." => {
                resolved.pop();
                continue;
            }
            _ => resolved.push(OsStr::from_bytes(part)),
        }
        let meta = symlink_metadata(resolved.as_path())?;
        if meta.file_type().is_symlink() {
            links += 1;
            if links > 255 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let link = crate::tree::unix::link_target(resolved, &mut target)?;
            resolved.pop();
            if link.starts_with(b"/") {
                resolved.clear();
                resolved.push("/");
            }
            next.clear();
            next.extend_from_slice(link);
            next.extend_from_slice(tail);
            std::mem::swap(pending, next);
            rest = pending;
        } else if !meta.is_dir() && !tail.is_empty() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
    }
    Ok(())
}

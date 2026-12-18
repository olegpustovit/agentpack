#[cfg(unix)]
use crate::tree::unix::{link_target, open_regular, WalkScratch};
#[cfg(windows)]
use crate::windows_fs::{self, open_regular, symlink_metadata, Metadata, WalkScratch};
use crate::{
    normalize::{JsonBytes, JsonString},
    sha256::Sha256,
    tree::append_relative,
};
use std::{
    ffi::OsStr,
    fmt::Write,
    io,
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
};
#[cfg(unix)]
use std::{
    fs::{symlink_metadata, Metadata},
    os::unix::fs::MetadataExt,
};

// The manifest covers authored staging content and excludes runtime state.
const DIRECTORIES: &[&str] = &[
    "skills",
    "commands",
    "agents",
    "rules",
    "hooks",
    "agentpack-hooks",
];
const FILES: &[&str] = &[
    ".lsp.json",
    ".claude-plugin/plugin.json",
    ".omp-plugin/plugin.json",
    ".mcp.json",
    "mcp.json",
    "mcp-code-servers.json",
    "mcp_config.json",
    "opencode.json",
    "agentpack-config.json",
    "agentpack-no-attribution.md",
    "AGENTS.md",
];

#[derive(Default)]
pub(crate) struct Manifest {
    walk: WalkScratch,
    probe: PathBuf,
    paths: Vec<u8>,
    files: Vec<Record>,
    links: Vec<ProjectLink>,
    names: Vec<u8>,
    read: Vec<u8>,
}

struct Record {
    path: Range<usize>,
    kind: &'static str,
    size: u64,
    mtime: i64,
    project: bool,
}

struct ProjectLink {
    name: Range<usize>,
    dev: u64,
    ino: u64,
}

impl Manifest {
    pub(crate) fn write(
        &mut self,
        project: &Path,
        roots: &[u8],
        hash: bool,
        out: &mut String,
    ) -> io::Result<()> {
        let result = self.write_manifest(project, roots, hash, out);
        self.read.fill(0);
        result
    }

    fn write_manifest(
        &mut self,
        project: &Path,
        roots: &[u8],
        hash: bool,
        out: &mut String,
    ) -> io::Result<()> {
        self.project_links(project)?;
        self.read.resize(32 * 1024, 0);
        out.push('{');
        if !roots.is_empty() {
            let wire = roots
                .strip_suffix(b"\0")
                .ok_or(io::ErrorKind::InvalidInput)?;
            let mut fields = wire.split(|&byte| byte == 0);
            let mut previous = "";
            while let Some(target) = fields.next() {
                let target = utf8(target)?;
                let root = fields
                    .next()
                    .and_then(crate::path_bytes)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                let root: &Path = root.as_ref();
                if target <= previous || !root.is_absolute() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                if !previous.is_empty() {
                    out.push(',');
                }
                previous = target;
                write!(out, "{}:", JsonString(target)).unwrap();
                self.root(root, hash, out)?;
            }
        }
        out.push('}');
        Ok(())
    }

    fn project_links(&mut self, project: &Path) -> io::Result<()> {
        self.links.clear();
        self.names.clear();
        if symlink_metadata(project).is_ok_and(|meta| meta.is_dir()) {
            self.walk.walk(project, |path, meta| {
                if mode_type(&meta).is_empty() {
                    let Some((dev, ino)) = identity(path, &meta)? else {
                        return Ok(());
                    };
                    let name = path
                        .file_name()
                        .ok_or(io::ErrorKind::InvalidData)?
                        .as_encoded_bytes();
                    self.links.push(ProjectLink {
                        name: append(&mut self.names, name),
                        dev,
                        ino,
                    });
                }
                Ok(())
            })?;
        }
        self.links
            .sort_unstable_by_key(|link| (&self.names[link.name.clone()], link.dev, link.ino));
        Ok(())
    }

    fn root(&mut self, root: &Path, hash: bool, out: &mut String) -> io::Result<()> {
        self.paths.clear();
        self.files.clear();
        let mut record = |path: &Path, meta: Metadata| {
            let mode = mode_type(&meta);
            let kind = match mode {
                "L" => "l",
                "" if executable(path, &meta)? => "x",
                "" => "f",
                "p" => "p---------",
                "S" => "S---------",
                "D" => "D---------",
                "Dc" => "Dc---------",
                _ => "?---------",
            };
            let project = if mode.is_empty() && !self.links.is_empty() {
                let name = path
                    .file_name()
                    .ok_or(io::ErrorKind::InvalidData)?
                    .as_encoded_bytes();
                let name = name
                    .windows(2)
                    .rposition(|pair| pair == b"--")
                    .map_or(name, |offset| &name[offset + 2..]);
                let first = self
                    .links
                    .partition_point(|link| &self.names[link.name.clone()] < name);
                if self
                    .links
                    .get(first)
                    .is_some_and(|link| &self.names[link.name.clone()] == name)
                {
                    identity(path, &meta)?.is_some_and(|(dev, ino)| {
                        self.links[first..]
                            .binary_search_by_key(&(name, dev, ino), |link| {
                                (&self.names[link.name.clone()], link.dev, link.ino)
                            })
                            .is_ok()
                    })
                } else {
                    false
                }
            } else {
                false
            };
            let start = self.paths.len();
            append_relative(&mut self.paths, root, path);
            self.files.push(Record {
                path: start..self.paths.len(),
                kind,
                size: meta.len(),
                mtime: mtime(&meta),
                project,
            });
            Ok(())
        };
        for name in FILES {
            set_path(&mut self.probe, root, name.as_bytes());
            if let Ok(meta) = symlink_metadata(&self.probe) {
                if !meta.is_dir() {
                    record(&self.probe, meta)?;
                }
            }
        }
        for name in DIRECTORIES {
            set_path(&mut self.probe, root, name.as_bytes());
            if symlink_metadata(&self.probe).is_ok_and(|meta| meta.is_dir()) {
                self.walk.walk(&self.probe, &mut record)?;
            }
        }
        self.files
            .sort_unstable_by_key(|file| &self.paths[file.path.clone()]);
        out.push('{');
        for (index, record) in self.files.iter().enumerate() {
            let path = &self.paths[record.path.clone()];
            set_path(&mut self.probe, root, path);
            if index != 0 {
                out.push(',');
            }
            write!(
                out,
                r#"{}:{{"kind":"{}","digest":"#,
                JsonBytes(path),
                record.kind
            )
            .unwrap();
            if record.kind == "l" {
                #[cfg(unix)]
                write!(
                    out,
                    "{}",
                    JsonBytes(link_target(&self.probe, &mut self.read)?)
                )
                .unwrap();
                #[cfg(windows)]
                windows_fs::with_link_target(&self.probe, |target| {
                    write!(out, "{}", JsonBytes(target.as_os_str().as_encoded_bytes())).unwrap();
                })?;
            } else if hash && matches!(record.kind, "f" | "x") {
                let hex = file_hash(&self.probe, &mut self.read)?;
                write!(out, "{}", JsonString(utf8(&hex)?)).unwrap();
            } else {
                out.push_str(r#""""#);
            }
            write!(out, r#","size":{},"mtime":{}"#, record.size, record.mtime).unwrap();
            if record.project {
                out.push_str(r#","project":true"#);
            }
            out.push('}');
        }
        out.push('}');
        Ok(())
    }
}

fn mode_type(meta: &Metadata) -> &'static str {
    #[cfg(unix)]
    return crate::tree::unix_mode_type(meta);
    #[cfg(windows)]
    return meta.mode_type();
}

fn file_hash(path: &Path, buffer: &mut [u8]) -> io::Result<[u8; 64]> {
    let mut file = open_regular(path)?;
    let mut hash = Sha256::new();
    loop {
        match file.read(buffer) {
            Ok(0) => return Ok(hash.hex()),
            Ok(count) => hash.update(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

fn append(buffer: &mut Vec<u8>, bytes: &[u8]) -> Range<usize> {
    let start = buffer.len();
    buffer.extend_from_slice(bytes);
    start..buffer.len()
}

fn set_path(path: &mut PathBuf, root: &Path, name: &[u8]) {
    path.clear();
    path.push(root);
    for component in name.split(|&byte| byte == b'/') {
        // The name is ASCII or came from complete OS path components.
        let name = unsafe { OsStr::from_encoded_bytes_unchecked(component) };
        #[cfg(unix)]
        path.push(name);
        #[cfg(windows)]
        windows_fs::push_component(path, name);
    }
}

fn identity(path: &Path, meta: &Metadata) -> io::Result<Option<(u64, u64)>> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok((meta.nlink() > 1).then_some((meta.dev(), meta.ino())))
    }
    #[cfg(windows)]
    {
        let _ = meta;
        windows_fs::hard_link_identity(path)
    }
}

fn executable(path: &Path, meta: &Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok(meta.mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        let _ = meta;
        windows_fs::executable(path)
    }
}

fn mtime(meta: &Metadata) -> i64 {
    #[cfg(unix)]
    return meta
        .mtime()
        .wrapping_mul(1_000_000_000)
        .wrapping_add(meta.mtime_nsec());
    #[cfg(windows)]
    return meta.mtime();
}

fn utf8(data: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(data).map_err(|_| io::ErrorKind::Unsupported.into())
}

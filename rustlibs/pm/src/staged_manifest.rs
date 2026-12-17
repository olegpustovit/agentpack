use crate::{
    normalize::JsonString,
    sha256::Sha256,
    tree::unix::{link_target, open_regular, WalkScratch},
};
use std::{
    fmt::Write,
    fs, io,
    io::Read,
    ops::Range,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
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
    kind: char,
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
        out: &mut String,
    ) -> io::Result<()> {
        let result = self.write_manifest(project, roots, out);
        self.read.fill(0);
        result
    }

    fn write_manifest(&mut self, project: &Path, roots: &[u8], out: &mut String) -> io::Result<()> {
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
                if target <= previous || !root.is_absolute() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                if !previous.is_empty() {
                    out.push(',');
                }
                previous = target;
                write!(out, "{}:", JsonString(target)).unwrap();
                self.root(root, out)?;
            }
        }
        out.push('}');
        Ok(())
    }

    fn project_links(&mut self, project: &Path) -> io::Result<()> {
        self.links.clear();
        self.names.clear();
        if fs::symlink_metadata(project).is_ok_and(|meta| meta.is_dir()) {
            self.walk.walk(project, |path, meta| {
                if meta.is_file() && meta.nlink() > 1 {
                    let name = path
                        .file_name()
                        .ok_or(io::ErrorKind::InvalidData)?
                        .as_bytes();
                    self.links.push(ProjectLink {
                        name: append(&mut self.names, name),
                        dev: meta.dev(),
                        ino: meta.ino(),
                    });
                }
                Ok(())
            })?;
        }
        self.links
            .sort_unstable_by_key(|link| (&self.names[link.name.clone()], link.dev, link.ino));
        Ok(())
    }

    fn root(&mut self, root: &Path, out: &mut String) -> io::Result<()> {
        self.paths.clear();
        self.files.clear();
        let mut record = |path: &Path, meta: fs::Metadata| {
            let kind = if meta.is_symlink() {
                'l'
            } else if meta.is_file() {
                if meta.mode() & 0o111 != 0 {
                    'x'
                } else {
                    'f'
                }
            } else {
                return Err(io::ErrorKind::Unsupported.into());
            };
            let relative = path
                .strip_prefix(root)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            let project = if meta.is_file() && meta.nlink() > 1 {
                let name = utf8(
                    path.file_name()
                        .ok_or(io::ErrorKind::InvalidData)?
                        .as_bytes(),
                )?;
                let name = name.rsplit_once("--").map_or(name, |(_, name)| name);
                self.links
                    .binary_search_by(|link| {
                        (&self.names[link.name.clone()], link.dev, link.ino).cmp(&(
                            name.as_bytes(),
                            meta.dev(),
                            meta.ino(),
                        ))
                    })
                    .is_ok()
            } else {
                false
            };
            self.files.push(Record {
                path: append(&mut self.paths, relative.as_os_str().as_bytes()),
                kind,
                size: meta.size(),
                mtime: meta
                    .mtime()
                    .wrapping_mul(1_000_000_000)
                    .wrapping_add(meta.mtime_nsec()),
                project,
            });
            Ok(())
        };
        for name in FILES {
            set_path(&mut self.probe, root, name);
            if let Ok(meta) = fs::symlink_metadata(&self.probe) {
                if !meta.is_dir() {
                    record(&self.probe, meta)?;
                }
            }
        }
        for name in DIRECTORIES {
            set_path(&mut self.probe, root, name);
            if fs::symlink_metadata(&self.probe).is_ok_and(|meta| meta.is_dir()) {
                self.walk.walk(&self.probe, &mut record)?;
            }
        }
        self.files
            .sort_unstable_by_key(|file| &self.paths[file.path.clone()]);
        out.push('{');
        for (index, record) in self.files.iter().enumerate() {
            let path = utf8(&self.paths[record.path.clone()])?;
            set_path(&mut self.probe, root, path);
            let hex;
            let digest = if record.kind == 'l' {
                utf8(link_target(&self.probe, &mut self.read)?)?
            } else {
                hex = file_hash(&self.probe, &mut self.read)?;
                utf8(&hex)?
            };
            if index != 0 {
                out.push(',');
            }
            write!(
                out,
                r#"{}:{{"kind":"{}","digest":{},"size":{},"mtime":{}"#,
                JsonString(path),
                record.kind,
                JsonString(digest),
                record.size,
                record.mtime
            )
            .unwrap();
            if record.project {
                out.push_str(r#","project":true"#);
            }
            out.push('}');
        }
        out.push('}');
        Ok(())
    }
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

fn set_path(path: &mut PathBuf, root: &Path, name: &str) {
    path.clear();
    path.push(root);
    path.push(name);
}

fn utf8(data: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(data).map_err(|_| io::ErrorKind::Unsupported.into())
}

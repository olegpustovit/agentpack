#[cfg(windows)]
use crate::windows_fs::{self, Metadata};
use crate::{
    normalize::{manifest_stubs, project_manifest_stubs},
    tree, Digest,
};
#[cfg(not(windows))]
use std::fs::{self, DirBuilder, Metadata, OpenOptions};
use std::{
    borrow::Cow,
    cell::RefCell,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

#[cfg(not(windows))]
pub(crate) use std::fs::symlink_metadata;
#[cfg(windows)]
pub(crate) use windows_fs::symlink_metadata;

const VENDOR_DIRS: [&str; 3] = [".claude-plugin", ".cursor-plugin", ".codex-plugin"];
const MARKETPLACES: [&str; 4] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    ".omp-plugin/marketplace.json",
];

#[derive(Default)]
struct LayoutPaths {
    parents: [PathBuf; 3],
    manifests: [PathBuf; 3],
    probe: PathBuf,
    legacy_mcp: PathBuf,
    canonical_mcp: PathBuf,
    canonical_root: PathBuf,
    canonical_probe: PathBuf,
    json: Vec<u8>,
}

thread_local! {
    static PATHS: RefCell<LayoutPaths> = RefCell::default();
}

fn join<'a>(path: &'a mut PathBuf, root: &Path, relative: &str) -> &'a Path {
    path.clear();
    path.push(root);
    #[cfg(not(windows))]
    path.push(relative);
    #[cfg(windows)]
    for name in relative.split('/') {
        windows_fs::push_component(path, std::ffi::OsStr::new(name));
    }
    path
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreparedKind {
    Skill = 1,
    Plugin = 2,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PreparedTree {
    pub kind: PreparedKind,
    pub digest: Digest,
}

#[derive(Debug)]
pub enum PrepareTreeError {
    Unsupported,
    NeedsProjectManifest,
    NeedsMarketplace,
    InvalidLayout,
    Mismatch(PreparedTree),
    Io(io::Error),
}

/// Metadata from authoritative validation of this tree's agentpack.toml.
pub struct ProjectMetadata<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub description: &'a str,
}

/// Normalizes and verifies an extracted tree in an exclusively held temporary
/// directory. Unsupported leaves the tree untouched. The caller must discard
/// any other rejected tree and owns promotion of an accepted tree.
pub fn prepare_tree(root: &Path, expected: &[u8]) -> Result<PreparedTree, PrepareTreeError> {
    match prepare_tree_with_project(root, expected, None) {
        Err(PrepareTreeError::NeedsProjectManifest) => Err(PrepareTreeError::Unsupported),
        result => result,
    }
}

/// Prepares a temporary tree with the same ownership contract as prepare_tree.
/// NeedsProjectManifest leaves the tree untouched and requests validated
/// metadata, including directory-derived defaults, for a second call.
pub fn prepare_tree_with_project(
    root: &Path,
    expected: &[u8],
    project: Option<ProjectMetadata<'_>>,
) -> Result<PreparedTree, PrepareTreeError> {
    prepare_raw_tree(
        root,
        expected,
        project.map(|project| {
            [
                project.name.as_bytes(),
                project.version.as_bytes(),
                project.description.as_bytes(),
            ]
        }),
    )
}

pub(crate) fn prepare_raw_tree(
    root: &Path,
    expected: &[u8],
    project: Option<[&[u8]; 3]>,
) -> Result<PreparedTree, PrepareTreeError> {
    let kind = normalize_tree(root, project)?;
    let digest = io_at(
        "hash package tree",
        root,
        tree::with_scratch(|scratch| scratch.digest(root)),
    )?;
    let tree = PreparedTree { kind, digest };
    if !expected.is_empty() && expected != tree.digest {
        return Err(PrepareTreeError::Mismatch(tree));
    }
    Ok(tree)
}

pub(crate) fn normalize_tree(
    root: &Path,
    project: Option<[&[u8]; 3]>,
) -> Result<PreparedKind, PrepareTreeError> {
    PATHS.with_borrow_mut(|paths| {
        let result = normalize_layout(root, project, paths);
        if root.as_os_str().len() > 8192 {
            *paths = LayoutPaths::default();
        }
        result
    })
}

fn normalize_layout(
    root: &Path,
    project: Option<[&[u8]; 3]>,
    paths: &mut LayoutPaths,
) -> Result<PreparedKind, PrepareTreeError> {
    use PrepareTreeError::{InvalidLayout, NeedsProjectManifest, Unsupported};
    if !symlink_metadata(root).is_ok_and(|meta| meta.is_dir()) {
        return Err(Unsupported);
    }
    let LayoutPaths {
        parents,
        manifests,
        probe,
        legacy_mcp,
        canonical_mcp,
        canonical_root,
        canonical_probe,
        json,
    } = paths;
    let mut metadata = |path: &Path, directory: bool| {
        checked_metadata(root, path, directory, canonical_root, canonical_probe)
    };
    let mut directories = [false; 3];
    let mut present = [false; 3];
    for (i, vendor) in VENDOR_DIRS.into_iter().enumerate() {
        let parent = join(&mut parents[i], root, vendor);
        let manifest = join(&mut manifests[i], parent, "plugin.json");
        directories[i] = metadata(parent, true)?.is_some();
        present[i] = directories[i] && metadata(manifest, false)?.is_some();
    }

    let source = present.iter().position(|&exists| exists);
    if source.is_some() || metadata(join(probe, root, "agentpack.toml"), false)?.is_some() {
        let stubs = match source {
            Some(_) if present.iter().all(|&exists| exists) => None,
            Some(source) => {
                let path = &manifests[source];
                json.clear();
                let mut file = io_at("open JSON", path, open_read(path))?;
                io_at("read JSON", path, file.read_to_end(json))?;
                Some(manifest_stubs(json).ok_or_else(|| {
                    PrepareTreeError::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("parse JSON {}: invalid plugin manifest", path.display()),
                    ))
                })?)
            }
            None => {
                let [name, version, description] = project.ok_or(NeedsProjectManifest)?;
                Some(project_manifest_stubs(name, version, description).ok_or(Unsupported)?)
            }
        };
        let legacy = join(legacy_mcp, root, ".mcp.json");
        let canonical = join(canonical_mcp, root, "mcp.json");
        let copy_mcp = match metadata(legacy, false)? {
            Some(meta) if metadata(canonical, false)?.is_none() => Some(io_at(
                "inspect executable mode",
                legacy,
                copy_mode(legacy, &meta),
            )?),
            _ => None,
        };
        let result = apply_plugin_layout(
            root,
            parents,
            manifests,
            directories,
            present,
            stubs.as_deref(),
            legacy,
            canonical,
            copy_mcp,
        );
        if let Some(stubs) = stubs {
            crate::output::VARIABLE.with(|slot| slot.recycle(stubs));
        }
        result?;
        Ok(PreparedKind::Plugin)
    } else if metadata(join(probe, root, ".omp-plugin"), true)?.is_some()
        && metadata(join(probe, root, ".omp-plugin/plugin.json"), false)?.is_some()
    {
        Ok(PreparedKind::Plugin)
    } else if metadata(join(probe, root, "SKILL.md"), false)?.is_some() {
        Ok(PreparedKind::Skill)
    } else if MARKETPLACES
        .iter()
        .any(|name| is_file(join(probe, root, name)))
    {
        Err(PrepareTreeError::NeedsMarketplace)
    } else {
        Err(InvalidLayout)
    }
}

fn apply_plugin_layout(
    root: &Path,
    parents: &[PathBuf; 3],
    manifests: &[PathBuf; 3],
    directories: [bool; 3],
    present: [bool; 3],
    stubs: Option<&[u8]>,
    legacy_mcp: &Path,
    canonical_mcp: &Path,
    copy_mcp: Option<u32>,
) -> Result<(), PrepareTreeError> {
    if let Some(stubs) = stubs {
        let delimiter = stubs
            .iter()
            .position(|&byte| byte == 0)
            .ok_or(PrepareTreeError::Unsupported)?;
        let (plain, cursor) = (&stubs[..delimiter], &stubs[delimiter + 1..]);
        for (i, stub) in [plain, cursor, plain].into_iter().enumerate() {
            if present[i] {
                continue;
            }
            if !directories[i] {
                io_at(
                    "create JSON parent",
                    &parents[i],
                    create_directory(&parents[i]),
                )?;
            }
            let path = &manifests[i];
            let destination = io_at("resolve JSON destination", path, new_file_path(root, path))?;
            let mut file = io_at("create JSON", path, create_file(&destination, 0o644))?;
            io_at("write JSON", path, file.write_all(stub))?;
        }
    }
    if let Some(mode) = copy_mcp {
        let destination = io_at(
            "resolve MCP configuration destination",
            canonical_mcp,
            new_file_path(root, canonical_mcp),
        )?;
        io_at(
            "copy MCP configuration to",
            canonical_mcp,
            copy_package_file(legacy_mcp, &destination, mode, false),
        )?;
    }
    Ok(())
}

fn new_file_path<'a>(root: &Path, path: &'a Path) -> io::Result<Cow<'a, Path>> {
    if !symlink_metadata(path).is_ok_and(|meta| is_link(&meta)) {
        return Ok(Cow::Borrowed(path));
    }
    // A dangling link can still name a writable in-package file.
    let root = root.canonicalize()?;
    let mut resolved = path.to_path_buf();
    for _ in 0..40 {
        let target = std::fs::read_link(&resolved)?;
        let next = resolved
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?
            .join(target);
        let parent = next
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?
            .canonicalize()?;
        if !parent.starts_with(&root) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        resolved = parent.join(next.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        match symlink_metadata(&resolved) {
            Ok(meta) if is_link(&meta) => continue,
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Cow::Owned(resolved));
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

#[cfg(windows)]
pub(crate) use windows_fs::create_directory;

#[cfg(not(windows))]
pub(crate) fn create_directory(path: &Path) -> io::Result<()> {
    let builder = &mut DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o755);
    }
    builder.create(path)
}

pub(crate) fn copy_package_file(
    source: &Path,
    destination: &Path,
    mode: u32,
    overwrite: bool,
) -> io::Result<()> {
    let mut input = open_read(source)?;
    #[cfg(windows)]
    let mut output = windows_fs::create_file(destination, overwrite)?;
    #[cfg(not(windows))]
    let mut output = if overwrite {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode);
        }
        options.open(destination)?
    } else {
        create_file(destination, mode)?
    };
    io::copy(&mut input, &mut output)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        output.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    #[cfg(windows)]
    {
        drop(output);
        windows_fs::set_executable(destination, mode & 0o111 != 0, overwrite)?;
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn copy_mode(_path: &Path, meta: &Metadata) -> io::Result<u32> {
    use std::os::unix::fs::PermissionsExt;
    Ok(0o644 | meta.permissions().mode() & 0o111)
}

#[cfg(windows)]
pub(crate) fn copy_mode(path: &Path, _meta: &Metadata) -> io::Result<u32> {
    let executable = windows_fs::executable(path)?;
    Ok(if executable { 0o755 } else { 0o644 })
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn copy_mode(_path: &Path, _meta: &Metadata) -> io::Result<u32> {
    Ok(0o644)
}

#[cfg(not(windows))]
fn open_read(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(windows)]
use windows_fs::{is_file, open_read};

#[cfg(not(windows))]
fn is_file(path: &Path) -> bool {
    path.is_file()
}

#[cfg(windows)]
fn create_file(path: &Path, _mode: u32) -> io::Result<File> {
    windows_fs::create_file(path, false)
}

#[cfg(not(windows))]
fn create_file(path: &Path, _mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(_mode);
    }
    options.open(path)
}

fn checked_metadata(
    root: &Path,
    path: &Path,
    directory: bool,
    resolved_root: &mut PathBuf,
    resolved_path: &mut PathBuf,
) -> Result<Option<Metadata>, PrepareTreeError> {
    let mut meta = match symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(PrepareTreeError::Unsupported),
    };
    if is_link(&meta) {
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        {
            crate::package_inventory::canonical(root, resolved_root)
                .map_err(|_| PrepareTreeError::Unsupported)?;
            match crate::package_inventory::canonical(path, resolved_path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err(PrepareTreeError::Unsupported),
            }
            if !resolved_path.starts_with(resolved_root) {
                return Err(PrepareTreeError::Unsupported);
            }
            meta = symlink_metadata(resolved_path.as_path())
                .map_err(|_| PrepareTreeError::Unsupported)?;
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        return Err(PrepareTreeError::Unsupported);
    }
    let matches_type = if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    };
    if matches_type && !is_link(&meta) {
        Ok(Some(meta))
    } else {
        Ok(None)
    }
}

#[cfg(not(windows))]
pub(crate) fn is_link(meta: &Metadata) -> bool {
    meta.is_symlink()
}

#[cfg(windows)]
pub(crate) fn is_link(meta: &Metadata) -> bool {
    meta.is_reparse()
}

fn io_at<T>(operation: &str, path: &Path, result: io::Result<T>) -> Result<T, PrepareTreeError> {
    result.map_err(|error| {
        PrepareTreeError::Io(io::Error::new(
            error.kind(),
            format!("{operation} {}: {error}", path.display()),
        ))
    })
}

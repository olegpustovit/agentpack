use crate::{
    normalize::{manifest_stubs, project_manifest_stubs},
    tree, Digest,
};
use std::{
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

const VENDOR_DIRS: [&str; 3] = [".claude-plugin", ".cursor-plugin", ".codex-plugin"];
const MARKETPLACES: [&str; 4] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    ".omp-plugin/marketplace.json",
];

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
    use PrepareTreeError::{InvalidLayout, NeedsProjectManifest, Unsupported};
    if metadata(root, true)?.is_none() {
        return Err(Unsupported);
    }
    let parents = VENDOR_DIRS.map(|dir| root.join(dir));
    let manifests = parents.each_ref().map(|dir| dir.join("plugin.json"));
    let mut directories = [false; 3];
    let mut present = [false; 3];
    for i in 0..manifests.len() {
        directories[i] = metadata(&parents[i], true)?.is_some();
        present[i] = directories[i] && metadata(&manifests[i], false)?.is_some();
    }

    let source = present.iter().position(|&exists| exists);
    let kind = if source.is_some() || metadata(&root.join("agentpack.toml"), false)?.is_some() {
        let stubs = match source {
            Some(_) if present.iter().all(|&exists| exists) => None,
            Some(source) => {
                let path = &manifests[source];
                let json = io_at("read JSON", path, fs::read(path))?;
                Some(manifest_stubs(&json).ok_or(Unsupported)?)
            }
            None => {
                let project = project.ok_or(NeedsProjectManifest)?;
                Some(
                    project_manifest_stubs(
                        project.name.as_bytes(),
                        project.version.as_bytes(),
                        project.description.as_bytes(),
                    )
                    .ok_or(Unsupported)?,
                )
            }
        };
        apply_plugin_layout(root, &parents, &manifests, directories, present, stubs)?;
        PreparedKind::Plugin
    } else {
        let omp = root.join(".omp-plugin");
        if metadata(&omp, true)?.is_some() && metadata(&omp.join("plugin.json"), false)?.is_some() {
            PreparedKind::Plugin
        } else if metadata(&root.join("SKILL.md"), false)?.is_some() {
            PreparedKind::Skill
        } else if MARKETPLACES.iter().any(|name| root.join(name).is_file()) {
            return Err(Unsupported);
        } else {
            return Err(InvalidLayout);
        }
    };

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

fn apply_plugin_layout(
    root: &Path,
    parents: &[PathBuf; 3],
    manifests: &[PathBuf; 3],
    directories: [bool; 3],
    present: [bool; 3],
    stubs: Option<Vec<u8>>,
) -> Result<(), PrepareTreeError> {
    // Work out all fallback cases before writing either manifests or MCP config.
    let legacy_mcp = root.join(".mcp.json");
    let canonical_mcp = root.join("mcp.json");
    let copy_mcp = match metadata(&legacy_mcp, false)? {
        Some(meta) if metadata(&canonical_mcp, false)?.is_none() => {
            Some(copy_mode(&legacy_mcp, &meta)?)
        }
        _ => None,
    };
    if let Some(stubs) = stubs {
        let end = stubs
            .iter()
            .position(|&b| b == 0)
            .ok_or(PrepareTreeError::Unsupported)?;
        let (plain, cursor) = (&stubs[..end], &stubs[end + 1..]);
        for i in 0..manifests.len() {
            if present[i] {
                continue;
            }
            if !directories[i] {
                let builder = &mut DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o755);
                }
                io_at(
                    "create JSON parent",
                    &parents[i],
                    builder.create(&parents[i]),
                )?;
            }
            let path = &manifests[i];
            let mut file = io_at("create JSON", path, create_file(path, 0o644))?;
            io_at(
                "write JSON",
                path,
                file.write_all(if i == 1 { cursor } else { plain }),
            )?;
        }
    }
    if let Some(mode) = copy_mcp {
        let mut input = io_at("open copy source", &legacy_mcp, File::open(&legacy_mcp))?;
        let mut output = io_at(
            "create copy destination",
            &canonical_mcp,
            create_file(&canonical_mcp, mode),
        )?;
        io_at("copy to", &canonical_mcp, io::copy(&mut input, &mut output))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            io_at(
                "set copied file permissions",
                &canonical_mcp,
                output.set_permissions(fs::Permissions::from_mode(mode)),
            )?;
        }
        #[cfg(windows)]
        if mode & 0o111 != 0 {
            drop(output);
            io_at(
                "set copied executable stream",
                &canonical_mcp,
                fs::write(tree::windows_executable_stream(&canonical_mcp), b"x"),
            )?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn copy_mode(_path: &Path, meta: &Metadata) -> Result<u32, PrepareTreeError> {
    use std::os::unix::fs::PermissionsExt;
    Ok(0o644 | meta.permissions().mode() & 0o111)
}

#[cfg(windows)]
fn copy_mode(path: &Path, _meta: &Metadata) -> Result<u32, PrepareTreeError> {
    let executable = io_at(
        "inspect executable stream",
        path,
        tree::windows_executable(path),
    )?;
    Ok(if executable { 0o755 } else { 0o644 })
}

#[cfg(not(any(unix, windows)))]
fn copy_mode(_path: &Path, _meta: &Metadata) -> Result<u32, PrepareTreeError> {
    Ok(0o644)
}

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

fn metadata(path: &Path, directory: bool) -> Result<Option<Metadata>, PrepareTreeError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(PrepareTreeError::Unsupported),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return Err(PrepareTreeError::Unsupported);
        }
    }
    let matches_type = if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    };
    if matches_type {
        Ok(Some(meta))
    } else {
        Err(PrepareTreeError::Unsupported)
    }
}

fn io_at<T>(operation: &str, path: &Path, result: io::Result<T>) -> Result<T, PrepareTreeError> {
    result.map_err(|error| {
        PrepareTreeError::Io(io::Error::new(
            error.kind(),
            format!("{operation} {}: {error}", path.display()),
        ))
    })
}

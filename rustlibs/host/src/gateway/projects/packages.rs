use super::{checkout, *};
use ap_abi::{ERR_OK, OP_PM_DECODE_PROJECT_LOCK, OP_PM_DECODE_PROJECT_MANIFEST};
use serde::Deserialize;
use std::{io, path::PathBuf};

const LIMIT: u64 = 8 << 20;
const UNKNOWN: Failure = (400, "choose a recent folder from this node");

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Package {
    module: String,
    commit: String,
    #[serde(alias = "contentHash")]
    content_hash: String,
    #[serde(alias = "cacheKey")]
    cache_key: String,
    kind: String,
    name: String,
    url: String,
    direct: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ProjectLock {
    packages: Vec<Package>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Binding {
    definition_root: String,
    folder_id: String,
}

fn pack_exists(root: &Path) -> bool {
    ["agentpack.toml", "pack.lock"].into_iter().any(|name| {
        root.join(name)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
    })
}

pub(super) fn definition(home: &Path, directory: &Path, node: &str) -> Result<PathBuf, Failure> {
    let (checkout_root, repo) = checkout::definition(directory);
    if let (Some(_), Some(repo)) = (checkout_root, repo) {
        return Ok(repo.to_owned());
    }
    for dir in [
        Some(directory),
        checkout_root.filter(|&root| root != directory),
    ]
    .into_iter()
    .flatten()
    {
        let file = checkout::state_dir(home, dir).join("environment.toml");
        let bytes = match checkout::metadata(&file, BODY_LIMIT) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(UNAVAILABLE),
        };
        let binding: Binding = toml_edit::de::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
        let root = binding.definition_root.trim();
        if !root.is_empty()
            && (binding.folder_id.is_empty()
                || folder_identity(dir).as_deref() == Some(&binding.folder_id))
        {
            let root = checkout::canonical(Path::new(root)).map_err(|_| UNAVAILABLE)?;
            return if pack_exists(&root) {
                Ok(root)
            } else {
                Err(UNAVAILABLE)
            };
        }
    }
    if let Some(key) = checkout_root.and_then(|checkout| checkout::key(checkout, node)) {
        if !key.starts_with("local:") && !key.starts_with("dir:") {
            let root = checkout::folded_root(home, &key);
            if root
                .join("agentpack.toml")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
            {
                return Ok(root);
            }
        }
    }
    Ok(repo.unwrap_or(directory).to_owned())
}

pub(super) fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, Failure> {
    match checkout::metadata(path, LIMIT) {
        Ok(data) => Ok(Some(data)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(UNAVAILABLE),
    }
}

pub(super) fn manifest(pm: &mut Handle, dir: &Path, data: &[u8]) -> Result<Value, Failure> {
    let name = dir.file_name().and_then(|s| s.to_str()).unwrap_or_default();
    let (status, [decoded]) = pm
        .invoke(
            OP_PM_DECODE_PROJECT_MANIFEST,
            &[data, name.as_bytes()],
            LIMIT as usize,
        )
        .map_err(|_| UNAVAILABLE)?;
    if status == ERR_OK {
        return serde_json::from_slice(&decoded).map_err(|_| UNAVAILABLE);
    }
    // PM owns the pack schema. Project app tables are host-owned and can be
    // removed from the manifest view before retrying validation of the pack.
    let raw = std::str::from_utf8(data).map_err(|_| UNAVAILABLE)?;
    let mut document = raw
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| UNAVAILABLE)?;
    let has_apps = document.remove("apps").is_some();
    let has_env = document.remove("env").is_some();
    if !has_apps && !has_env {
        return Err(UNAVAILABLE);
    }
    let (status, [decoded]) = pm
        .invoke(
            OP_PM_DECODE_PROJECT_MANIFEST,
            &[document.to_string().as_bytes(), name.as_bytes()],
            LIMIT as usize,
        )
        .map_err(|_| UNAVAILABLE)?;
    if status != ERR_OK {
        return Err(UNAVAILABLE);
    }
    serde_json::from_slice(&decoded).map_err(|_| UNAVAILABLE)
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct McpCommand {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing)]
    url: Option<String>,
}

pub(in crate::gateway) fn mcp_command(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    const INVALID: Failure = (400, "choose an available project folder and MCP server");
    const MISSING: Failure = (404, "project MCP command not found");
    let name = call
        .arg("name")
        .filter(|name| !name.is_empty())
        .ok_or(INVALID)?;
    let directory = Path::new(call.arg("directory").unwrap_or_default());
    if !directory.is_absolute() || !recent_directory(g.db, directory)? {
        return Err(INVALID);
    }
    let directory = checkout::canonical(directory).map_err(|_| INVALID)?;
    let node = mesh::node_id(g.db)?;
    let definition = definition(g.archive.home, &directory, &node)?;
    let data = read_optional(&definition.join("agentpack.toml"))?.ok_or(MISSING)?;
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    let manifest = manifest(&mut pm, &definition, &data)?;
    let server = manifest["mcp"]["servers"]
        .get(name)
        .filter(|server| server["command"].is_string())
        .ok_or(MISSING)?;
    let mut view: McpCommand = serde_json::from_value(server.clone()).map_err(|_| UNAVAILABLE)?;
    if view.url.is_some() {
        return Err(MISSING);
    }
    view.name = name.to_owned();
    super::json(view)
}

pub(in crate::gateway) fn packages(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let raw = call.arg("directory").unwrap_or_default();
    let directory = Path::new(raw);
    if !directory.is_absolute() || !recent_directory(g.db, directory)? {
        return Err(UNKNOWN);
    }
    let directory = checkout::canonical(directory).map_err(|_| UNKNOWN)?;
    let node = mesh::node_id(g.db)?;
    super::json(read_packages(g.archive.home, &directory, &node)?)
}

pub(super) fn read_packages(
    home: &Path,
    directory: &Path,
    node: &str,
) -> Result<Vec<Package>, Failure> {
    let definition = definition(home, directory, node)?;
    let lock = read_optional(&definition.join("pack.lock"))?;
    let manifest_bytes = read_optional(&definition.join("agentpack.toml"))?;
    let packages = if lock.is_some() || manifest_bytes.is_some() {
        let mut pm = libraries::load_pinned("pm")
            .and_then(|lib| lib.allocate())
            .map_err(|_| UNAVAILABLE)?;
        let result = if let Some(data) = lock {
            let (status, [decoded]) = pm
                .invoke(OP_PM_DECODE_PROJECT_LOCK, &[&data], LIMIT as usize)
                .map_err(|_| UNAVAILABLE)?;
            if status != ERR_OK {
                return Err(UNAVAILABLE);
            }
            serde_json::from_slice::<ProjectLock>(&decoded)
                .map_err(|_| UNAVAILABLE)?
                .packages
        } else {
            Vec::new()
        };
        if let Some(data) = manifest_bytes {
            manifest(&mut pm, &definition, &data)?;
        }
        result
    } else {
        Vec::new()
    };
    Ok(packages)
}

use super::{checkout, mcp_bindings, *};
use crate::cli::definition::{
    lock, mcp,
    mode::{ModeDefinition, Selection, Selector},
};
use crate::gateway::credentials::mcp::login_url;
use ap_abi::{ERR_OK, OP_PM_DECODE_PROJECT_LOCK};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::{io, path::PathBuf};

const LIMIT: u64 = 8 << 20;
const UNKNOWN: Failure = (400, "choose a recent folder from this node");

#[derive(Serialize)]
pub(super) struct Package {
    pub(super) module: String,
    commit: String,
    content_hash: String,
    cache_key: String,
    kind: String,
    name: String,
    url: String,
    direct: bool,
}

impl From<lock::Package> for Package {
    fn from(package: lock::Package) -> Self {
        let lock::Package {
            module,
            commit,
            content_hash,
            cache_key,
            kind,
            name,
            url,
            direct,
            ..
        } = package;
        Self {
            module,
            commit,
            content_hash,
            cache_key,
            kind,
            name,
            url,
            direct,
        }
    }
}

#[derive(Default)]
pub(super) struct Contents {
    pub packages: Vec<Package>,
    pub mcp: Vec<Value>,
    pub modes: Vec<Value>,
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
    definition_using(home, directory, |root| checkout::key(root, node))
}

pub(super) fn definition_using(
    home: &Path,
    directory: &Path,
    read_key: impl FnOnce(&Path) -> Option<String>,
) -> Result<PathBuf, Failure> {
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
    if let Some(key) = checkout_root.and_then(read_key) {
        if !key.starts_with("local:") && !key.starts_with("dir:") {
            let root = checkout::folded_root(home, &key);
            if root
                .join("agentpack.toml")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
            {
                pack::bind(home, &root, checkout_root.unwrap()).map_err(|_| UNAVAILABLE)?;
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
    let text = std::str::from_utf8(data).map_err(|_| UNAVAILABLE)?;
    crate::cli::definition::decode_manifest(pm, text, name).map_err(|_| UNAVAILABLE)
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
    if !known_project_directory(g, call, directory)? {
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
    if !known_project_directory(g, call, directory)? {
        return Err(UNKNOWN);
    }
    let directory = checkout::canonical(directory).map_err(|_| UNKNOWN)?;
    let node = mesh::node_id(g.db)?;
    super::json(read_packages(g.archive.home, &directory, &node)?)
}

pub(in crate::gateway) fn package_latest(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        directory: PathBuf,
        #[serde(default)]
        refresh: bool,
    }
    let input: Input = match read(&mut request) {
        Ok(input) => input,
        Err(error) => return call.finish(request, Err(error)),
    };
    let known = project_access(g, call);
    call.background(g, request, move |home, event| {
        let mut db = crate::gateway::sessions::connection().map_err(|_| UNAVAILABLE)?;
        if !known(&mut db, home, &input.directory)? {
            return Err(UNKNOWN);
        }
        let directory = checkout::canonical(&input.directory).map_err(|_| UNKNOWN)?;
        let root = definition(home, &directory, &mesh::node_id(&mut db)?)?;
        drop(db);
        let (lock, project) = project_files(&mut None, &root)?;
        let rows = crate::cli::definition::github::latest::check(home, &lock, &project, input.refresh);
        if rows.iter().any(|row| row["state"] == "unknown") {
            event.lock().unwrap().fail("Could not compare all project package commits");
        }
        super::json(serde_json::json!({"packages": rows}))
    });
}

pub(super) fn read_packages(
    home: &Path,
    directory: &Path,
    node: &str,
) -> Result<Vec<Package>, Failure> {
    let (lock, _) = project_files(&mut None, &definition(home, directory, node)?)?;
    Ok(lock.packages.into_iter().map(Package::from).collect())
}

// `pm` is allocated on first use and kept by the caller: loading it hashes the whole library.
pub(super) fn project_files(
    pm: &mut Option<Handle>,
    definition: &Path,
) -> Result<(lock::Lock, Value), Failure> {
    let lock = read_optional(&definition.join("pack.lock"))?;
    let source = read_optional(&definition.join("agentpack.toml"))?;
    if lock.is_none() && source.is_none() {
        return Ok((lock::Lock::default(), Value::Null));
    }
    let pm = match pm {
        Some(pm) => pm,
        None => pm.insert(
            libraries::load_pinned("pm")
                .and_then(|lib| lib.allocate())
                .map_err(|_| UNAVAILABLE)?,
        ),
    };
    let lock = if let Some(data) = lock {
        let (status, [decoded]) = pm
            .invoke(OP_PM_DECODE_PROJECT_LOCK, &[&data], LIMIT as usize)
            .map_err(|_| UNAVAILABLE)?;
        if status != ERR_OK {
            return Err(UNAVAILABLE);
        }
        serde_json::from_slice::<lock::Lock>(&decoded).map_err(|_| UNAVAILABLE)?
    } else {
        lock::Lock::default()
    };
    let project = source
        .as_deref()
        .map(|data| manifest(pm, definition, data))
        .transpose()?
        .unwrap_or(Value::Null);
    Ok((lock, project))
}

pub(super) fn contents(
    pm: &mut Option<Handle>,
    home: &Path,
    directory: &Path,
    node: &str,
    use_cached_git: bool,
) -> Result<Contents, Failure> {
    let definition = definition_using(home, directory, |root| {
        if use_cached_git {
            let id = folder_identity(root);
            let key = checkout::listing_identity(root, node, id.as_deref()).1?;
            // A folded pack can bind this checkout, so verify its key before that write.
            if pack_exists(&checkout::folded_root(home, &key)) {
                return checkout::key(root, node);
            }
            Some(key)
        } else {
            checkout::key(root, node)
        }
    })?;
    contents_at(pm, home, directory, &definition)
}

pub(super) fn contents_at(
    pm: &mut Option<Handle>,
    home: &Path,
    directory: &Path,
    definition: &Path,
) -> Result<Contents, Failure> {
    let (lock, project) = project_files(pm, definition)?;
    let entries = mcp::entries(home, directory, &lock, &project);
    let bindings = checkout::state_dir(home, definition);
    let urls = mcp_bindings::read::<String>(&bindings.join("mcp-logins.json"))
        .map(|(_, map)| map)
        .unwrap_or_default();
    let plugins =
        mcp_bindings::read::<mcp::settings::PluginLogin>(&bindings.join("mcp-plugin-logins.json"))
            .map(|(_, map)| map)
            .unwrap_or_default();
    let mcp: Vec<Value> = entries
        .into_iter()
        .map(|(name, entry)| {
            let record = mcp::describe(&name, &entry);
            let record = lock
                .mcp_servers
                .iter()
                .find(|saved| saved["name"] == name && saved["definition"] == record["definition"])
                .unwrap_or(&record);
            let mut view = serde_json::json!({"name":name,"source":entry.source});
            for field in [
                "launcher",
                "status",
                "package",
                "version",
                "integrity",
                "host",
                "reason",
            ] {
                view[field] = Value::String(record[field].as_str().unwrap_or_default().into());
            }
            if let Some(module) = entry.module {
                view["module"] = module.into();
            }
            let server = &entry.server;
            if server["disabled"] == true {
                view["disabled"] = true.into();
            }
            let has_auth = server["headers"].as_object().is_some_and(|headers| {
                headers
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case("authorization"))
            });
            if server["credential"].as_str().is_none_or(str::is_empty) && !has_auth {
                if let Some(url) = server["url"]
                    .as_str()
                    .and_then(|url| login_url(url).ok())
                    .filter(|url| !url.contains('?'))
                {
                    if let Some(login) = plugins.get(&name).filter(|login| {
                        entry.source == "plugin"
                            && view["module"] == login.module
                            && login.url == url
                    }) {
                        view["project_login"] = true.into();
                        if !login.credential.is_empty() {
                            view["login"] = login.credential.clone().into();
                        }
                    } else if let Some(login) = urls.get(&url).filter(|id| !id.is_empty()) {
                        view["login"] = login.clone().into();
                    }
                    view["url"] = url.into();
                    if let Some(transport) = server["type"].as_str().filter(|kind| !kind.is_empty())
                    {
                        view["transport"] = transport.into();
                    }
                }
            }
            view
        })
        .collect();
    let packages: Vec<_> = lock.packages.into_iter().map(Package::from).collect();
    let mut definitions = project
        .get("modes")
        .and_then(|value| {
            serde_json::from_value::<BTreeMap<String, ModeDefinition>>(value.clone()).ok()
        })
        .unwrap_or_default();
    definitions.entry("default".into()).or_default();
    let modes = definitions
        .into_iter()
        .map(|(name, mode)| project_mode(name, &mode, &packages, &mcp))
        .collect();
    Ok(Contents {
        packages,
        mcp,
        modes,
    })
}

fn project_mode(
    name: String,
    definition: &ModeDefinition,
    packages: &[Package],
    mcp: &[Value],
) -> Value {
    let mut off = Vec::new();
    let mut partial = Vec::new();
    let mut off_mcp = Vec::new();
    if let Ok(effective) = Selection::new(Some(definition)) {
        let enabled: Vec<_> = definition
            .enable
            .iter()
            .filter_map(|raw| Selector::parse(raw).ok())
            .collect();
        let disabled: Vec<_> = definition
            .disable
            .iter()
            .filter_map(|raw| Selector::parse(raw).ok())
            .collect();
        for package in packages {
            let whole = |selectors: &[Selector]| {
                selectors.iter().any(|selector| matches!(selector, Selector::Package(module, None) if module == &package.module))
            };
            if enabled.iter().chain(&disabled).any(|selector| matches!(selector, Selector::Package(module, Some(_)) if module == &package.module)) {
                partial.push(&package.module);
            } else if whole(&disabled) || (!whole(&enabled) && definition.base != "all") {
                off.push(&package.module);
            }
        }
        off_mcp.extend(
            mcp.iter()
                .filter_map(|server| server["name"].as_str().filter(|name| !effective.mcp(name))),
        );
    }
    serde_json::json!({"name":name,"off_packages":off,"partial_packages":partial,"off_mcp":off_mcp})
}

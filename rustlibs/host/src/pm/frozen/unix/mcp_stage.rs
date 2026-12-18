use super::{Error, Handle, Lock, Manifest, ModeSelection, PLUGIN_ROOT_VARS, PLUGIN_DATA_VARS, rejected};
use crate::cli::definition::mcp::{Entry, merge_project};
use serde::Serialize;
use serde_json::Value;
use std::{collections::{BTreeMap, BTreeSet}, fs, path::{Component, Path}};

pub(super) const FILE: &str = "mcp-code-servers.json";
pub(super) const PENDING: &str = ".mcp-code-servers.json";

pub(super) fn native_server(entry: &Entry) -> bool {
    let server = &entry.server;
    entry.module.is_none()
        && server["credential"].as_str().is_none_or(str::is_empty)
        && (server["command"].as_str().is_some() && server["url"].is_null() && server["oauth"].is_null()
            || server["url"].as_str().is_some() && server["command"].is_null())
}

pub(super) fn finish(
    mut entries: BTreeMap<String, Entry>,
    workspace: &Path,
    manifest: Option<&Manifest>,
    mode: &ModeSelection<'_>,
) -> BTreeMap<String, Entry> {
    merge_project(
        &mut entries,
        workspace,
        manifest
            .and_then(|m| m.mcp.as_ref())
            .unwrap_or(&Value::Null),
    );
    entries.retain(|name, _| mode.allows("mcp:", name));
    entries
}

pub(super) fn resolve_plugin_paths(
    pm: &mut Handle,
    entries: &mut BTreeMap<String, Entry>,
    lock: &Lock,
    mode: ModeSelection<'_>,
    project: &Path,
    generation: &Path,
) -> Result<(), Error> {
    let roots = generation.join("plugin-roots");
    let mut staged = BTreeSet::new();
    for entry in entries.values_mut() {
        let Some(module) = entry.module.as_deref() else { continue };
        let server = &mut entry.server;
        let cwd = server["cwd"].as_str().filter(|cwd| !Path::new(cwd).is_absolute() && !cwd.contains("${")).map(str::to_owned);
        if let Some(cwd) = &cwd {
            server["cwd"] = plugin_cwd(cwd).into();
        }
        let mut uses_root = false;
        let mut uses_data = false;
        path_values(server, |value| {
            uses_root |= PLUGIN_ROOT_VARS.iter().any(|key| value.contains(key));
            uses_data |= PLUGIN_DATA_VARS.iter().any(|key| value.contains(key));
        });
        if !uses_root && !uses_data {
            if let Some(cwd) = cwd {
                server["cwd"] = cwd.into();
            }
            continue;
        }
        if uses_root {
            let package = lock.packages.iter().find(|package| package.module == module)
                .ok_or_else(|| rejected("MCP server package disappeared from pack.lock"))?;
            let root = roots.join(&package.cache_key[..16]);
            if staged.insert(&package.cache_key) {
                let (home, _, _) = super::generation::locations(project)?;
                let [input]: [super::Input<'_>; 1] = super::plan_inputs(
                    pm, &home.join("cache"), std::slice::from_ref(package), &[0], ModeSelection(None),
                )?.try_into().map_err(|_| rejected("missing MCP package input"))?;
                fs::create_dir_all(&roots).map_err(|error| super::io_error(&roots, error))?;
                let scratch = tempfile::tempdir_in(&roots).map_err(|error| super::io_error(&roots, error))?;
                super::copy_input(&input, scratch.path())?;
                if input.restore {
                    super::prepare_local(pm, scratch.path(), package)?;
                } else {
                    super::verify(pm, scratch.path(), &package.content_hash)?;
                }
                super::select_package_files(pm, scratch.path(), package, mode, false)?;
                if super::exists(&root)? {
                    fs::remove_dir_all(&root).map_err(|error| super::io_error(&root, error))?;
                }
                super::stage_member(scratch.path(), &root)?;
            }
            substitute(server, &PLUGIN_ROOT_VARS, &root)?;
        }
        if uses_data {
            substitute(server, &PLUGIN_DATA_VARS, &super::plugin_data_dir(project, module)?)?;
        }
    }
    Ok(())
}

fn plugin_cwd(cwd: &str) -> String {
    let mut parts = vec![PLUGIN_ROOT_VARS[2]];
    for component in Path::new(cwd).components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir if parts.last().is_some_and(|part| *part != "..") => { parts.pop(); }
            component => parts.push(component.as_os_str().to_str().unwrap()),
        }
    }
    if parts.is_empty() { ".".into() } else { parts.join("/") }
}

fn substitute(server: &mut Value, variables: &[&str], path: &Path) -> Result<(), Error> {
    let path = path.to_str().ok_or_else(|| rejected("MCP plugin path must be UTF-8"))?;
    path_values(server, |value| {
        for variable in variables {
            if value.contains(variable) {
                *value = value.replace(variable, path);
            }
        }
    });
    Ok(())
}

fn path_values(server: &mut Value, mut visit: impl FnMut(&mut String)) {
    let mut update = |value: &mut Value| {
        if let Value::String(value) = value {
            visit(value);
        }
    };
    for field in ["command", "cwd"] {
        if let Some(value) = server.get_mut(field) {
            update(value);
        }
    }
    if let Some(args) = server.get_mut("args").and_then(Value::as_array_mut) {
        args.iter_mut().for_each(&mut update);
    }
    for field in ["env", "headers"] {
        if let Some(values) = server.get_mut(field).and_then(Value::as_object_mut) {
            values.values_mut().for_each(&mut update);
        }
    }
}

#[derive(Default, Serialize)]
struct Server<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    credential: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sse: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    headers: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    env: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    module: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    oauth: bool,
}

pub(super) fn stage(
    root: &Path,
    target: &str,
    entries: BTreeMap<String, Entry>,
) -> Result<(), Error> {
    let mut servers = BTreeMap::new();
    for (name, entry) in &entries {
        let v = &entry.server;
        if v["disabled"] == true {
            continue;
        }
        let value = |key| v[key].as_str().filter(|s| !s.is_empty());
        let (url, command) = (value("url"), value("command"));
        if url.is_some() == command.is_some() {
            continue;
        }
        let object = |key| {
            v.get(key)
                .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
        };
        servers.insert(
            name,
            Server {
                credential: value("credential"),
                url,
                command,
                sse: value("type").is_some_and(|s| s.eq_ignore_ascii_case("sse")),
                headers: object("headers"),
                args: v
                    .get("args")
                    .filter(|v| v.as_array().is_some_and(|a| !a.is_empty())),
                env: object("env"),
                cwd: value("cwd"),
                module: entry.module.as_deref(),
                oauth: !v["oauth"].is_null(),
            },
        );
    }
    if servers.is_empty() {
        return Ok(());
    }
    let path = root.join(PENDING);
    let contents = serde_json::to_string(&BTreeMap::from([(target, servers)]))
        .map_err(|_| rejected("encode staged MCP servers"))?;
    if contents.len() > 1 << 20 {
        return Err(rejected("staged MCP configuration exceeds 1 MiB"));
    }
    crate::launch::files::write_private(&path, crate::pm::go_json_escapes(&contents).as_bytes())
        .map_err(rejected)
}

pub(super) fn publish(pending: &Path, bundle: &Path, target: &str) -> Result<(), Error> {
    use crate::launch::mcp::CodeServer;
    let Some(staged) = crate::launch::files::read_regular(pending)? else { return Ok(()); };
    let target_file = bundle.join(FILE);
    fs::create_dir_all(bundle).map_err(|error| super::io_error(bundle, error))?;
    if let Some(native) = crate::launch::files::read_regular(&target_file)? {
        type Servers = BTreeMap<String, BTreeMap<String, CodeServer>>;
        let decode = |bytes: &[u8]| serde_json::from_slice::<Servers>(bytes).map_err(|_| rejected("invalid staged MCP servers"));
        let mut staged = decode(&staged)?;
        let mut native = decode(&native)?;
        if let Some(entries) = native.remove(target) {
            staged.entry(target.to_owned()).or_default().extend(entries);
        }
        let encoded = serde_json::to_string(&staged).map_err(|_| rejected("encode staged MCP servers"))?;
        crate::launch::files::write_private(&target_file, crate::pm::go_json_escapes(&encoded).as_bytes())?;
        fs::remove_file(pending).map_err(|error| super::io_error(pending, error))?;
    } else {
        fs::rename(pending, &target_file).map_err(|error| super::io_error(&target_file, error))?;
    }
    Ok(())
}

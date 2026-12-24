use super::{Error, Handle, Lock, Manifest, Selection, PLUGIN_DATA_VARS, PLUGIN_ROOT_VARS, rejected};
use crate::cli::definition::mcp::{Entry, apply_enabled, authored_entries, manifest_entries, mcp_warning};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

pub(super) fn finish(
    entries: BTreeMap<String, Entry>,
    authored: Option<&Value>,
    manifest: Option<&Manifest>,
    mode: &Selection,
    lock: &Lock,
) -> BTreeMap<String, Entry> {
    finish_with_warnings(entries, authored, manifest, mode, lock, mcp_warning)
}

pub(super) fn finish_with_warnings(
    mut entries: BTreeMap<String, Entry>,
    authored: Option<&Value>,
    manifest: Option<&Manifest>,
    mode: &Selection,
    lock: &Lock,
    warn: impl FnMut(&str, &str),
) -> BTreeMap<String, Entry> {
    let project = manifest.and_then(|m| m.mcp.as_ref()).unwrap_or(&Value::Null);
    manifest_entries(&mut entries, project);
    if let Some(authored) = authored.filter(|_| mode.authored("mcp.json")) {
        authored_entries(&mut entries, authored, warn);
    }
    for (name, server) in &lock.global_servers {
        // The project's own entry wins; this replaces only a global plugin's server.
        if entries.get(name).is_none_or(|entry| entry.module.as_ref().is_some_and(|module| lock.is_global(module))) {
            entries.insert(name.clone(), Entry { source: "global", module: None, server: server.clone() });
        } else {
            crate::launch::global::warn(&format!("MCP server {name:?}"), "this project already defines it");
        }
    }
    apply_enabled(&mut entries, project);
    entries.retain(|name, _| mode.mcp(name));
    entries
}

pub(super) struct PluginPaths<'a> {
    pub(super) roots: Vec<(&'a super::Package, PathBuf)>,
    pub(super) data: Vec<PathBuf>,
}

pub(super) fn project_plugin_paths<'a>(
    entries: &mut BTreeMap<String, Entry>,
    lock: &'a Lock,
    project: &Path,
    generation: &Path,
) -> Result<PluginPaths<'a>, Error> {
    let roots = generation.join("plugin-roots");
    let mut planned = PluginPaths { roots: Vec::new(), data: Vec::new() };
    let mut staged = BTreeSet::new();
    for entry in entries.values_mut() {
        let Some(module) = entry.module.as_deref() else {
            continue;
        };
        let server = &mut entry.server;
        let cwd = server["cwd"]
            .as_str()
            .filter(|cwd| !Path::new(cwd).is_absolute() && !cwd.contains("${"))
            .map(str::to_owned);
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
            let package = lock
                .packages
                .iter()
                .find(|package| package.module == module)
                .ok_or_else(|| rejected("MCP server package disappeared from pack.lock"))?;
            let key = package.cache_key.get(..16).ok_or_else(|| rejected("invalid MCP package cache key"))?;
            let root = roots.join(key);
            substitute(server, &PLUGIN_ROOT_VARS, &root)?;
            if staged.insert(&package.cache_key) {
                planned.roots.push((package, root));
            }
        }
        if uses_data {
            let data = super::plugin_data_path(project, module)?;
            substitute(server, &PLUGIN_DATA_VARS, &data)?;
            planned.data.push(data);
        }
    }
    Ok(planned)
}

pub(super) fn resolve_plugin_paths(
    pm: &mut Handle,
    entries: &mut BTreeMap<String, Entry>,
    lock: &Lock,
    mode: &Selection,
    project: &Path,
    generation: &Path,
) -> Result<(), Error> {
    let planned = project_plugin_paths(entries, lock, project, generation)?;
    for (package, root) in planned.roots {
        let (home, _, _) = super::generation::locations(project)?;
        let [input]: [super::Input<'_>; 1] = super::plan_inputs(
            pm,
            &home,
            std::slice::from_ref(package),
            &[0],
            &Selection::new(None).map_err(rejected)?,
            false,
        )?
        .try_into()
        .map_err(|_| rejected("missing MCP package input"))?;
        let roots = root.parent().unwrap();
        fs::create_dir_all(roots).map_err(|error| super::io_error(roots, error))?;
        let scratch = tempfile::tempdir_in(roots).map_err(|error| super::io_error(roots, error))?;
        super::prepare_snapshot(pm, &input, scratch.path())?;
        super::select_package_files(pm, scratch.path(), package, mode, false)?;
        if super::exists(&root)? {
            fs::remove_dir_all(&root).map_err(|error| super::io_error(&root, error))?;
        }
        super::stage_member(scratch.path(), &root, false)?;
    }
    for directory in planned.data {
        fs::create_dir_all(&directory).map_err(|error| super::io_error(&directory, error))?;
    }
    Ok(())
}

fn plugin_cwd(cwd: &str) -> String {
    let mut parts = vec![PLUGIN_ROOT_VARS[2]];
    for component in Path::new(cwd).components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir if parts.last().is_some_and(|part| *part != "..") => {
                parts.pop();
            }
            component => parts.push(component.as_os_str().to_str().unwrap()),
        }
    }
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

fn substitute(server: &mut Value, variables: &[&str], path: &Path) -> Result<(), Error> {
    let path = path
        .to_str()
        .ok_or_else(|| rejected("MCP plugin path must be UTF-8"))?;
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

pub(super) fn write_native_config(
    stage: &Path,
    home: &Path,
    state: &Path,
    entries: BTreeMap<String, Entry>,
    manifest: Option<&Value>,
) -> Result<(), Error> {
    let Some(config) = crate::launch::mcp::bindings::apply(home, state, entries, manifest)? else {
        return Ok(());
    };
    let data =
        serde_json::to_vec(&config).map_err(|_| rejected("encode staged native MCP settings"))?;
    if data.len() > 1 << 20 {
        return Err(rejected("staged MCP configuration exceeds 1 MiB"));
    }
    crate::launch::files::write_private(&stage.join(crate::launch::mcp::NATIVE_INPUT), &data)?;
    Ok(())
}

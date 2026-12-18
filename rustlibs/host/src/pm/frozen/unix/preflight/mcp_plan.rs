use super::{Error, Handle, digest, io_error};
use crate::{cli::definition::mcp::Entry, launch::claude, libraries};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Read, os::unix::fs::PermissionsExt, path::Path};

use super::super::{Lock, Selection, generation, mcp, mcp_stage, open_package_file};

pub(super) fn claude_artifacts(
    pm: &mut Handle,
    plan: &mut Vec<Value>,
    mut entries: BTreeMap<String, Entry>,
    lock: &Lock,
    selected: &Selection,
    definition: &Path,
    mode: &str,
) -> Result<(), Error> {
    if entries.is_empty() {
        return Ok(());
    }
    let (home, state, modes) = generation::locations(definition)?;
    let component = crate::cli::definition::mode_component(mode);
    let published = generation::lease_published(&modes, &state, &component)?;
    let legacy = modes.join(&component);
    let stage = published
        .as_ref()
        .map_or(legacy.as_path(), |(root, _)| root);
    let mut trees = mcp::Trees::new(stage);
    for (name, entry) in &mut entries {
        if let Some(server) = mcp::pin(name, &entry.server, &lock.mcp_servers, Some(&mut trees))? {
            entry.server = server;
        }
    }
    let paths = mcp_stage::project_plugin_paths(&mut entries, lock, definition, stage)?;
    plugin_artifacts(pm, plan, &home.join("cache"), paths, selected)?;
    for (path, spec) in trees.files {
        let name = path.file_name().unwrap().to_string_lossy();
        let output = format!("mcp-trees/{name}");
        plan.push(json!({
            "id": format!("mcp-tree:{output}"), "kind": "mcp_tree", "name": name,
            "winner": "lock", "output_path": output, "evidence": "generated",
            "properties": {"rendered_digest": digest(spec.render()?.as_bytes())},
        }));
    }
    let definitions: BTreeMap<_, _> = entries
        .iter()
        .map(|(name, entry)| {
            let mut server = entry.server.clone();
            if let Some(fields) = server.as_object_mut() {
                fields.remove("credential");
            }
            (name, server)
        })
        .collect();
    let config = json!({"servers": definitions});
    let projection = claude::project_mcp(&config)?
        .ok_or_else(|| super::super::rejected("missing Claude MCP projection"))?;
    let mut library = libraries::load_pinned("harness_claude")?.allocate()?;
    let [settings, config] = projection.render(&mut library, claude::keep_attribution())?;
    plan.push(json!({
        "id": "settings:claude:agentpack-overlay", "kind": "settings_file",
        "name": "agentpack-settings.json", "output_path": "agentpack-settings.json",
        "winner": "agentpack_overlay", "evidence": "generated",
        "properties": {
            "target": "claude", "rendered_digest": digest(&settings),
            "merge_order": ["agentpack_attribution_policy", "merged_mcp_allowlist"],
        },
    }));
    for (name, entry) in entries {
        let mut properties = json!({"target": "claude", "source": entry.source});
        if let Some(field) = projection.omissions.get(name.as_str()) {
            properties["dropped_fields"] = json!([field]);
            properties["warnings"] = json!([claude::mcp_warning(&name, field)]);
        }
        let mut record = json!({
            "id": format!("mcp:{name}:claude"), "kind": "mcp_server", "name": name,
            "winner": entry.source, "evidence": "generated", "properties": properties,
        });
        if let Some(module) = entry.module {
            record["module"] = module.into();
        }
        plan.push(record);
    }
    let root: BTreeMap<String, &RawValue> = serde_json::from_slice(&config)
        .map_err(|_| super::super::rejected("invalid Claude MCP projection"))?;
    let servers = root
        .get("mcpServers")
        .ok_or_else(|| super::super::rejected("missing Claude mcpServers projection"))?;
    plan.push(json!({
        "id": "mcp-file:claude:.mcp.json", "kind": "mcp_file", "name": ".mcp.json",
        "winner": "merged", "output_path": ".mcp.json", "evidence": "generated",
        "properties": {
            "target": "claude", "scope": "mcpServers",
            "scope_digest": super::super::provenance::hex(&Sha256::digest(servers.get())),
            "merge_order": ["plugin definitions", "agentpack.toml", ".agents/mcp.json"],
        },
    }));
    Ok(())
}

fn plugin_artifacts(
    pm: &mut Handle,
    plan: &mut Vec<Value>,
    cache: &Path,
    paths: mcp_stage::PluginPaths<'_>,
    selected: &Selection,
) -> Result<(), Error> {
    for (package, destination) in paths.roots {
        let module = &package.module;
        let source = cache.join(&package.cache_key);
        let canonical = source
            .canonicalize()
            .map_err(|error| io_error(&source, error))?;
        let (status, [snapshot]) = pm.invoke(
            ap_abi::OP_PM_STAGE_SNAPSHOT,
            &[canonical.as_os_str().as_encoded_bytes(), b"metadata"],
            super::super::MAX_WIRE,
        )?;
        let source_digest = snapshot
            .split(|&byte| byte == 0)
            .next()
            .filter(|data| status == ap_abi::ERR_OK && data.len() == 64)
            .and_then(|data| std::str::from_utf8(data).ok())
            .ok_or_else(|| super::super::rejected("invalid MCP package snapshot"))?;
        plan.push(json!({
            "id": format!("mcp-plugin-root:{module}"), "kind": "mcp_plugin_root",
            "name": module, "module": module, "winner": "package", "evidence": "generated",
            "properties": {"source_digest": source_digest},
        }));
        let dir = rustix::fs::openat(
            rustix::fs::CWD,
            &source,
            super::super::directory_flags(),
            rustix::fs::Mode::empty(),
        )
        .map_err(|error| io_error(&source, error.into()))?;
        let root = destination.file_name().unwrap().to_string_lossy();
        for path in super::super::list_files(pm, &source)? {
            let relative = path.to_str().unwrap();
            if !selected.package(module, relative) {
                continue;
            }
            let file = source.join(&path);
            let info = file
                .symlink_metadata()
                .map_err(|error| io_error(&file, error))?;
            let mut properties =
                json!({"target": "mcp_plugin_root", "mode": info.permissions().mode() & 0o777});
            if info.is_symlink() {
                if !file
                    .canonicalize()
                    .is_ok_and(|path| path.starts_with(&canonical))
                {
                    continue;
                }
                properties["link_target"] =
                    json!(fs::read_link(&file).map_err(|error| io_error(&file, error))?);
                properties["mode"] = 0.into();
            } else if info.is_file() {
                let mut input =
                    open_package_file(&dir, &path).map_err(|error| io_error(&file, error))?;
                let mut hash = Sha256::new();
                let mut buffer = [0; 32 * 1024];
                loop {
                    let count = input
                        .read(&mut buffer)
                        .map_err(|error| io_error(&file, error))?;
                    if count == 0 {
                        break;
                    }
                    hash.update(&buffer[..count]);
                }
                properties["rendered_digest"] =
                    format!("sha256:{}", super::super::provenance::hex(&hash.finalize())).into();
            } else {
                continue;
            }
            let output = format!("plugin-roots/{root}/{relative}");
            plan.push(json!({
                "id": format!("mcp-plugin-file:{module}:{output}"), "kind": "mcp_plugin_file",
                "name": path.file_name().unwrap().to_string_lossy(), "module": module,
                "winner": "package", "output_path": output, "evidence": "generated",
                "properties": properties,
            }));
        }
    }
    for path in paths.data {
        let name = path.file_name().unwrap().to_string_lossy();
        plan.push(json!({
            "id": format!("mcp-plugin-data:{name}"), "kind": "mcp_plugin_data_dir",
            "name": name, "winner": "plugin", "output_path": format!("plugin-data/{name}"),
            "evidence": "generated",
        }));
    }
    Ok(())
}

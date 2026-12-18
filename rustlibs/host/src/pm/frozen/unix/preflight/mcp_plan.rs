use super::{Error, Handle, digest, io_error};
use crate::{
    cli::definition::{document::decode_toml, mcp::Entry},
    launch::{agy, claude, codex, cursor, grok, mcp::omission_warning, omp, opencode},
    libraries,
};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
};

use super::super::{Lock, Selection, mcp, mcp_stage, open_package_file};

pub(super) struct Input {
    entries: BTreeMap<String, Entry>,
    config: Value,
}

pub(super) fn prepare(
    pm: &mut Handle,
    plan: &mut Vec<Value>,
    mut entries: BTreeMap<String, Entry>,
    lock: &Lock,
    selected: &Selection,
    definition: &Path,
    cache: &Path,
    stage: &Path,
) -> Result<Option<Input>, Error> {
    if entries.is_empty() {
        return Ok(None);
    }
    let mut trees = mcp::Trees::new(stage);
    for (name, entry) in &mut entries {
        if let Some(server) = mcp::pin(name, &entry.server, &lock.mcp_servers, Some(&mut trees))? {
            entry.server = server;
        }
    }
    let paths = mcp_stage::project_plugin_paths(&mut entries, lock, definition, stage)?;
    plugin_artifacts(pm, plan, cache, paths, selected)?;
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
    Ok(Some(Input { entries, config }))
}

impl Input {
    pub(super) fn render(
        &self,
        plan: &mut Vec<Value>,
        target: &str,
        seed: &[u8],
        opencode: Option<(&opencode::Profile, &opencode::inputs::NativeServers)>,
    ) -> Result<Vec<u8>, Error> {
        let config = &self.config;
        let mut library = libraries::load_pinned(&format!("harness_{target}"))?.allocate()?;
        let mut omissions = BTreeMap::new();
        let mut shadowed = BTreeSet::new();
        let mut merge_order = vec!["plugin definitions", "agentpack.toml", ".agents/mcp.json"];
        let mut cursor_native = None;
        let (name, scope, rendered) = if target == "claude" {
            let projection = claude::project_mcp(config)?
                .ok_or_else(|| super::super::rejected("missing Claude MCP projection"))?;
            let [settings, rendered] =
                projection.render(&mut library, claude::keep_attribution())?;
            record_claude_settings(plan, &settings);
            for (name, field) in projection.omissions {
                omissions.insert(
                    name,
                    (vec![field], omission_warning("Claude Code", name, &[field])),
                );
            }
            (".mcp.json", "mcpServers", rendered)
        } else if target == "cursor" {
            let native = crate::launch::user_home()?.join(".cursor/mcp.json");
            let user = crate::launch::files::read_regular(&native)?;
            let projection = cursor::project_mcp(
                &mut library,
                user.as_deref(),
                Some(config),
                |name, fields| {
                    omissions.insert(
                        name,
                        (fields.to_vec(), omission_warning("Cursor", name, fields)),
                    );
                },
            )?;
            cursor_native = projection.merged;
            let pack = projection
                .pack
                .ok_or_else(|| super::super::rejected("missing Cursor MCP projection"))?;
            shadowed = pack.shadowed;
            merge_order.push("Cursor target projection");
            ("mcp.json", "mcpServers", pack.config)
        } else if matches!(target, "codex" | "grok") {
            merge_order.insert(0, "user config (existing names win)");
            let agent = if target == "codex" { "Codex" } else { "Grok" };
            let omit = |name, fields: &[&'static str]| {
                omissions.insert(
                    name,
                    (fields.to_vec(), omission_warning(agent, name, fields)),
                );
            };
            let mut user = if target == "codex" {
                codex::parse_config(seed)?
            } else {
                grok::parse(seed)?
            };
            shadowed = if target == "codex" {
                codex::project_mcp(&mut library, &mut user, config, omit)?.shadowed
            } else {
                grok::enable_bundle(&mut library, &mut user)?;
                let shape = decode_toml(&user.to_string())?;
                super::settings::record_grok_settings(plan, &shape["plugins"])?;
                let entries = config["servers"].as_object().unwrap();
                grok::project_mcp(&mut library, &mut user, entries, config, omit)?.shadowed
            };
            ("config.toml", "mcp_servers", user.to_string().into_bytes())
        } else if let Some((profile, native)) = opencode {
            merge_order.insert(0, profile.mcp_seed_order());
            let projection =
                profile.project_mcp(&mut library, native, config, |name, fields| {
                    omissions.insert(
                        name,
                        (fields.to_vec(), omission_warning("OpenCode", name, fields)),
                    );
                })?;
            shadowed = projection.shadowed;
            (profile.config_file, "mcp", projection.config)
        } else {
            let (agent, file) = if target == "agy" {
                merge_order.push("Antigravity target projection");
                ("Antigravity", "mcp_config.json")
            } else {
                ("OMP", ".mcp.json")
            };
            let omit = |name, fields: &[&'static str]| {
                omissions.insert(
                    name,
                    (fields.to_vec(), omission_warning(agent, name, fields)),
                );
            };
            let projection = if target == "agy" {
                agy::project_mcp(&mut library, config, omit)?
            } else {
                omp::project_mcp(&mut library, config, omit)?
            };
            let projection =
                projection.ok_or_else(|| super::super::rejected("missing JSON MCP projection"))?;
            (file, "mcpServers", projection.config)
        };
        for (name, entry) in &self.entries {
            let mut properties = json!({"target": target, "source": entry.source});
            if let Some((fields, warning)) = omissions.get(name.as_str()) {
                properties["dropped_fields"] = json!(fields);
                properties["warnings"] = json!([warning]);
            }
            let winner = if shadowed.contains(name.as_str()) {
                "user"
            } else {
                &entry.source
            };
            let mut record = json!({
                "id": format!("mcp:{name}:{target}"), "kind": "mcp_server", "name": name,
                "winner": winner, "evidence": "generated", "properties": properties,
            });
            if let Some(module) = &entry.module {
                record["module"] = json!(module);
            }
            plan.push(record);
        }
        record_file(plan, target, name, scope, &rendered, &merge_order)?;
        if let Some(merged) = cursor_native {
            record_file(
                plan,
                target,
                "fake-home/.cursor/mcp.json",
                "mcpServers",
                merged.as_bytes(),
                &[
                    "pack MCP projection",
                    "user ~/.cursor/mcp.json (existing names win)",
                ],
            )?;
        }
        Ok(rendered)
    }
}

fn record_file(
    plan: &mut Vec<Value>,
    target: &str,
    name: &str,
    scope: &str,
    data: &[u8],
    merge_order: &[&str],
) -> Result<(), Error> {
    let hash = if name.ends_with(".toml") {
        let text = std::str::from_utf8(data).map_err(|error| error.to_string())?;
        let root = decode_toml(text)?;
        let section = serde_json::to_string(&root[scope]).map_err(|error| error.to_string())?;
        Sha256::digest(crate::pm::go_json_escapes(&section))
    } else {
        let root: BTreeMap<String, &RawValue> = serde_json::from_slice(data)
            .map_err(|_| super::super::rejected("invalid JSON MCP projection"))?;
        Sha256::digest(root.get(scope).map_or("null", |section| section.get()))
    };
    plan.push(json!({
        "id": format!("mcp-file:{target}:{name}"), "kind": "mcp_file", "name": name,
        "winner": "merged", "output_path": name, "evidence": "generated",
        "properties": {
            "target": target, "scope": scope,
            "scope_digest": super::super::provenance::hex(&hash),
            "merge_order": merge_order,
        },
    }));
    Ok(())
}

fn record_claude_settings(plan: &mut Vec<Value>, settings: &[u8]) {
    plan.push(json!({
        "id": "settings:claude:agentpack-overlay", "kind": "settings_file",
        "name": "agentpack-settings.json", "output_path": "agentpack-settings.json",
        "winner": "agentpack_overlay", "evidence": "generated",
        "properties": {
            "target": "claude", "rendered_digest": digest(settings),
            "merge_order": ["agentpack_attribution_policy", "merged_mcp_allowlist"],
        },
    }));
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
        let dir = super::super::open_package_root(&source)?;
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
                super::super::provenance::hash_file(&mut input, &mut hash)
                    .map_err(|error| io_error(&file, error))?;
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

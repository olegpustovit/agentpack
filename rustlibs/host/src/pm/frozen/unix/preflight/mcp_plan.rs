use super::{Error, Handle, digest, io_error};
use crate::{cli::definition::{document::decode_toml, mcp::Entry}, launch::{agy, claude, codex, cursor, grok, mcp::omission_warning, omp, opencode}, libraries};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, BTreeSet}, fs, os::unix::fs::PermissionsExt, path::Path};

use super::super::{Lock, Selection, mcp, mcp_stage, open_package_file};

#[derive(Default)]
pub(super) struct Seeds {
    pub(super) grok: Option<Vec<u8>>,
    pub(super) opencode: Option<Vec<u8>>,
}

pub(super) fn artifacts(
    pm: &mut Handle,
    plan: &mut Vec<Value>,
    mut entries: BTreeMap<String, Entry>,
    lock: &Lock,
    selected: &Selection,
    definition: &Path,
    workspace: &Path,
    cache: &Path,
    stage: &Path,
    target: &str,
) -> Result<Seeds, Error> {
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
    let targets: Vec<_> = if target.is_empty() {
        crate::launch::registry::HARNESSES.iter().map(|harness| harness.target()).collect()
    } else {
        vec![target]
    };
    let mut seeds = Seeds::default();
    for target in targets {
        let output = target_artifacts(plan, &entries, &config, workspace, target)?;
        match target {
            "opencode" => seeds.opencode = output,
            "grok" => seeds.grok = output,
            _ => (),
        }
    }
    Ok(seeds)
}

fn target_artifacts(
    plan: &mut Vec<Value>,
    entries: &BTreeMap<String, Entry>,
    config: &Value,
    workspace: &Path,
    target: &str,
) -> Result<Option<Vec<u8>>, Error> {
    let opencode = (target == "opencode").then(|| opencode::Profile::for_preflight(workspace)).transpose()?;
    let relative = match target {
        "cursor" => Some(".cursor/cli-config.json"),
        "codex" => Some(".codex/config.toml"),
        "grok" => Some(".grok/config.toml"),
        _ => None,
    };
    let seed = if let Some(relative) = relative {
        let path = crate::launch::user_home()?.join(relative);
        record_seed(plan, target, &path, &format!("~/{relative}"))?
    } else if let Some(profile) = &opencode {
        let path = profile.seed_path();
        record_seed(plan, target, &path, &path.to_string_lossy())?
    } else {
        None
    };
    let mut library = (!entries.is_empty() || matches!(target, "claude" | "grok"))
        .then(|| libraries::load_pinned(&format!("harness_{target}"))?.allocate())
        .transpose()?;
    let grok_config = if target == "grok" {
        let mut config = grok::parse(seed.as_deref().unwrap_or_default())?;
        grok::enable_bundle(library.as_mut().unwrap(), &mut config)?;
        let scope = "plugins";
        plan.push(json!({
            "id": "settings:grok:plugins", "kind": "settings_section", "name": scope,
            "winner": "agentpack_overlay", "output_path": "config.toml", "evidence": "generated",
            "properties": {
                "target": target, "scope": scope, "scope_digest": toml_scope(&config.to_string(), scope)?,
                "merge_order": ["user ~/.grok/config.toml", "enable agentpack-bundle while retaining enabled plugins"],
            },
        }));
        Some(config)
    } else {
        None
    };
    if entries.is_empty() {
        if target == "claude" {
            let (_, companions) = claude::companions(library.as_mut().unwrap())?;
            let (_, settings) = super::super::claude::split_companions(&companions)?;
            record_claude_settings(plan, settings);
        }
        return Ok(None);
    }
    let mut library = library.unwrap();
    let mut omissions = BTreeMap::new();
    let mut shadowed = BTreeSet::new();
    let mut merge_order = vec!["plugin definitions", "agentpack.toml", ".agents/mcp.json"];
    if matches!(target, "codex" | "grok") {
        merge_order.insert(0, "user config (existing names win)");
    }
    let (name, scope, rendered) = if target == "claude" {
        let projection = claude::project_mcp(config)?
            .ok_or_else(|| super::super::rejected("missing Claude MCP projection"))?;
        let [settings, rendered] = projection.render(&mut library, claude::keep_attribution())?;
        record_claude_settings(plan, &settings);
        for (name, field) in projection.omissions {
            omissions.insert(name, (vec![field], omission_warning("Claude Code", name, &[field])));
        }
        (".mcp.json", "mcpServers", rendered)
    } else if target == "cursor" {
        let native = crate::launch::user_home()?.join(".cursor/mcp.json");
        let user = crate::launch::files::read_regular(&native)?;
        let projection = cursor::project_mcp(&mut library, user.as_deref(), Some(config), |name, fields| {
            omissions.insert(name, (fields.to_vec(), omission_warning("Cursor", name, fields)));
        })?;
        if let Some(merged) = projection.merged {
            record_file(plan, target, "fake-home/.cursor/mcp.json", "mcpServers", merged.as_bytes(), &[
                "pack MCP projection", "user ~/.cursor/mcp.json (existing names win)",
            ])?;
        }
        let pack = projection.pack.ok_or_else(|| super::super::rejected("missing Cursor MCP projection"))?;
        shadowed = pack.shadowed;
        merge_order.push("Cursor target projection");
        ("mcp.json", "mcpServers", pack.config)
    } else if let Some(mut native) = grok_config {
        let entries = config["servers"].as_object().unwrap();
        let projection = grok::project_mcp(&mut library, &mut native, entries, config, |name, fields| {
            omissions.insert(name, (fields.to_vec(), omission_warning("Grok", name, fields)));
        })?;
        shadowed = projection.shadowed;
        ("config.toml", "mcp_servers", native.to_string().into_bytes())
    } else if target == "codex" {
        let mut native = codex::parse_config(seed.as_deref().unwrap_or_default())?;
        let projection = codex::project_mcp(&mut library, &mut native, config, |name, fields| {
            omissions.insert(name, (fields.to_vec(), omission_warning("Codex", name, fields)));
        })?;
        shadowed = projection.shadowed;
        ("config.toml", "mcp_servers", native.to_string().into_bytes())
    } else if let Some(profile) = opencode {
        let projection = profile.project_mcp(&mut library, workspace, config, |name, fields| {
            omissions.insert(name, (fields.to_vec(), omission_warning("OpenCode", name, fields)));
        })?;
        shadowed = projection.shadowed;
        merge_order.insert(0, profile.mcp_seed_order());
        (profile.config_file, "mcp", projection.config)
    } else {
        let (agent, file) = if target == "agy" {
            merge_order.push("Antigravity target projection");
            ("Antigravity", "mcp_config.json")
        } else {
            ("OMP", ".mcp.json")
        };
        let omit = |name, fields: &[&'static str]| {
            omissions.insert(name, (fields.to_vec(), omission_warning(agent, name, fields)));
        };
        let projection = if target == "agy" {
            agy::project_mcp(&mut library, config, omit)?
        } else {
            omp::project_mcp(&mut library, config, omit)?
        };
        let projection = projection.ok_or_else(|| super::super::rejected("missing JSON MCP projection"))?;
        (file, "mcpServers", projection.config)
    };
    for (name, entry) in entries {
        let mut properties = json!({"target": target, "source": entry.source});
        if let Some((fields, warning)) = omissions.get(name.as_str()) {
            properties["dropped_fields"] = json!(fields);
            properties["warnings"] = json!([warning]);
        }
        let winner = if shadowed.contains(name.as_str()) { "user" } else { &entry.source };
        let mut record = json!({
            "id": format!("mcp:{name}:{target}"), "kind": "mcp_server", "name": name,
            "winner": winner, "evidence": "generated", "properties": properties,
        });
        if let Some(module) = &entry.module {
            record["module"] = module.as_str().into();
        }
        plan.push(record);
    }
    record_file(plan, target, name, scope, &rendered, &merge_order)?;
    Ok(matches!(target, "opencode" | "grok").then_some(rendered))
}

fn record_file(plan: &mut Vec<Value>, target: &str, name: &str, scope: &str, data: &[u8], merge_order: &[&str]) -> Result<(), Error> {
    let scope_digest = if name.ends_with(".toml") {
        toml_scope(std::str::from_utf8(data).map_err(|_| super::super::rejected("invalid TOML MCP projection"))?, scope)?
    } else {
        let root: BTreeMap<String, &RawValue> = serde_json::from_slice(data)
            .map_err(|_| super::super::rejected("invalid JSON MCP projection"))?;
        let section = root.get(scope).map_or("null", |value| value.get());
        super::super::provenance::hex(&Sha256::digest(section))
    };
    plan.push(json!({
        "id": format!("mcp-file:{target}:{name}"), "kind": "mcp_file", "name": name,
        "winner": "merged", "output_path": name, "evidence": "generated",
        "properties": {
            "target": target, "scope": scope, "scope_digest": scope_digest,
            "merge_order": merge_order,
        },
    }));
    Ok(())
}

fn toml_scope(data: &str, scope: &str) -> Result<String, Error> {
    let config = decode_toml(data)?;
    let section = crate::pm::go_json_escapes(&config[scope].to_string());
    Ok(super::super::provenance::hex(&Sha256::digest(section)))
}

fn record_seed(plan: &mut Vec<Value>, target: &str, path: &Path, source: &str) -> Result<Option<Vec<u8>>, Error> {
    let bytes = crate::launch::files::read_regular(path)?;
    let mut properties = json!({
        "source": source, "exists": bytes.is_some(),
        "merge_order": ["native user seed retained", "agentpack-owned sections overlaid"],
    });
    if let Some(bytes) = &bytes {
        let mut shape = if path.extension().is_some_and(|extension| extension == "toml") {
            decode_toml(std::str::from_utf8(bytes).map_err(|_| super::super::rejected("TOML settings seed is not UTF-8"))?)?
        } else if bytes.is_empty() {
            Value::Null
        } else {
            let text = std::str::from_utf8(bytes).map_err(|_| super::super::rejected("JSON settings seed is not UTF-8"))?;
            jsonc_parser::cst::CstRootNode::parse(text, &Default::default())
                .ok().and_then(|root| root.to_serde_value())
                .ok_or_else(|| super::super::rejected("invalid JSON settings seed"))?
        };
        redact_seed(&mut shape);
        properties["ordered_values"] = shape;
        properties["source_digest"] = digest(bytes).into();
    }
    plan.push(json!({
        "id": format!("settings-seed:{target}"), "kind": "settings_seed", "name": source,
        "winner": "user_seed", "evidence": "generated", "properties": properties,
    }));
    Ok(bytes)
}

fn redact_seed(value: &mut Value) {
    *value = match value {
        Value::Array(values) => return values.iter_mut().for_each(redact_seed),
        Value::Object(values) => return values.values_mut().for_each(redact_seed),
        Value::String(_) => "<redacted:string>".into(),
        Value::Bool(_) => "<redacted:bool>".into(),
        Value::Number(_) => "<redacted:number>".into(),
        Value::Null => "<redacted:null>".into(),
    };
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

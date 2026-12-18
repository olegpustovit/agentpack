use super::mcp_plan;
use super::{Error, Value, digest, json};
use crate::{
    launch::{self, files::read_regular, grok, opencode},
    libraries,
};
use serde_json::Map;
use std::path::Path;

pub(super) fn append(
    plan: &mut Vec<Value>,
    target: &str,
    workspace: &Path,
    mcp: Option<&mcp_plan::Input>,
    language_config: &str,
    source_warnings: &[(String, String)],
) -> Result<(), Error> {
    let home =
        std::env::home_dir().ok_or_else(|| super::super::rejected("cannot find the user home"))?;
    let mut language_configs = Vec::new();
    for current in [
        "claude", "cursor", "codex", "opencode", "grok", "agy", "omp",
    ] {
        if !target.is_empty() && target != current {
            continue;
        }
        let native = match current {
            "cursor" => Some(".cursor/cli-config.json"),
            "codex" => Some(".codex/config.toml"),
            "grok" => Some(".grok/config.toml"),
            _ => None,
        };
        let opencode = (current == "opencode")
            .then(|| -> Result<_, Error> {
                let profile = opencode::Profile::detect(workspace)?;
                let native = profile.native_servers(workspace)?;
                Ok((profile, native))
            })
            .transpose()?;
        let seed = if let Some(relative) = native {
            Some((home.join(relative), format!("~/{relative}")))
        } else {
            opencode.as_ref().map(|(profile, _)| {
                let path = profile.seed_path();
                let label = path.display().to_string();
                (path, label)
            })
        };
        let mut native_config = Value::Null;
        let mut seed_bytes = Vec::new();
        if let Some((path, label)) = seed {
            let data = read_regular(&path)?;
            let mut props = json!({
                "source": label, "exists": data.is_some(),
                "merge_order": ["native user seed retained", "agentpack-owned sections overlaid"],
            });
            if let Some(bytes) = data {
                let mut shape = seed_shape(&path, &bytes)?;
                if matches!(current, "grok" | "opencode") {
                    native_config = shape.clone();
                }
                redact(&mut shape);
                props["source_digest"] = digest(&bytes).into();
                props["ordered_values"] = shape;
                seed_bytes = bytes;
            }
            plan.push(
                json!({"id":format!("settings-seed:{current}"),"kind":"settings_seed",
                "name":label,"winner":"user_seed","evidence":"generated","properties":props}),
            );
        }
        if current == "claude" && mcp.is_none() {
            let settings = super::super::claude::settings_bytes();
            plan.push(json!({"id":"settings:claude:agentpack-overlay","kind":"settings_file",
                "name":"agentpack-settings.json","output_path":"agentpack-settings.json",
                "winner":"agentpack_overlay","evidence":"generated","properties":{
                    "target":"claude","merge_order":["agentpack_attribution_policy","merged_mcp_allowlist"],
                    "rendered_digest":digest(&settings),
                }}));
        } else if current == "grok" && mcp.is_none() {
            let mut grok = native_config.clone();
            let plugins = &mut grok["plugins"];
            if plugins.is_null() {
                *plugins = json!({});
            }
            let enabled = plugins
                .as_object_mut()
                .ok_or_else(|| {
                    super::super::rejected(
                        "plan Grok plugin settings: plugins must be a TOML table",
                    )
                })?
                .entry("enabled")
                .or_insert_with(|| json!([]));
            let enabled = enabled
                .as_array_mut()
                .filter(|entries| entries.iter().all(Value::is_string))
                .ok_or_else(|| {
                    super::super::rejected(
                        "plan Grok plugin settings: plugins.enabled must be an array of strings",
                    )
                })?;
            if !enabled.iter().any(|entry| entry == "agentpack-bundle") {
                enabled.push("agentpack-bundle".into());
            }
            record_grok_settings(plan, plugins)?;
        }
        let opencode = opencode.as_ref().map(|(profile, native)| (profile, native));
        let rendered_mcp = mcp
            .map(|mcp| mcp.render(plan, current, &seed_bytes, opencode))
            .transpose()?;
        append_lsp(
            &mut language_configs,
            current,
            opencode,
            &seed_bytes,
            native_config,
            rendered_mcp.as_deref(),
            language_config,
        )?;
    }
    for (index, (source, warning)) in source_warnings.iter().enumerate() {
        plan.push(json!({
            "id": format!("lsp-source-omission:{index}"), "kind": "lsp_omission",
            "name": source, "winner": "omitted", "omitted": true,
            "reason": warning, "evidence": "generated",
        }));
    }
    plan.extend(language_configs);
    Ok(())
}

pub(super) fn record_grok_settings(plan: &mut Vec<Value>, plugins: &Value) -> Result<(), Error> {
    let section = serde_json::to_string(plugins).map_err(|error| error.to_string())?;
    let encoded = crate::pm::go_json_escapes(&section);
    plan.push(json!({"id":"settings:grok:plugins","kind":"settings_section",
        "name":"plugins","output_path":"config.toml","winner":"agentpack_overlay","evidence":"generated",
        "properties":{"target":"grok","scope":"plugins",
            "scope_digest":digest(encoded.as_bytes()).trim_start_matches("sha256:"),
            "merge_order":["user ~/.grok/config.toml","enable agentpack-bundle while retaining enabled plugins"],
        }}));
    Ok(())
}

fn append_lsp(
    plan: &mut Vec<Value>,
    target: &str,
    opencode: Option<(&opencode::Profile, &opencode::inputs::NativeServers)>,
    seed_bytes: &[u8],
    seed: Value,
    rendered_mcp: Option<&[u8]>,
    language_config: &str,
) -> Result<(), Error> {
    match target {
        "claude" | "omp" => lsp_file(plan, target, ".lsp.json", "lsp", language_config.as_bytes()),
        "grok" => {
            let mut config = grok::parse(rendered_mcp.unwrap_or(seed_bytes))?;
            if grok::enable_lsp(&mut config)? {
                lsp_warning(
                    plan,
                    target,
                    0,
                    "Grok user config already disables LSP tools",
                );
            }
            let seed = toml_edit::de::from_str(&config.to_string())
                .map_err(|_| super::super::rejected("invalid Grok LSP configuration"))?;
            let data = grok_toml(&seed)?;
            lsp_file(plan, target, "lsp.json", "lsp", language_config.as_bytes());
            lsp_file(plan, target, "config.toml", "features", data.as_bytes());
        }
        "opencode" => {
            let (profile, native) = opencode.expect("OpenCode settings profile");
            let native_version = profile.uses_native_config();
            let mut config: Map<String, Value> = if let Some(bytes) = rendered_mcp {
                serde_json::from_slice(bytes)
                    .map_err(|_| super::super::rejected("invalid OpenCode MCP projection"))?
            } else if native_version || seed.is_null() {
                Map::new()
            } else {
                seed.as_object()
                    .cloned()
                    .ok_or_else(|| super::super::rejected("invalid OpenCode settings seed"))?
            };
            config
                .entry("$schema")
                .or_insert_with(|| "https://opencode.ai/config.json".into());
            if !launch::keep_attribution() {
                opencode::add_attribution_instructions(&mut config);
            }
            let servers: Map<String, Value> = serde_json::from_str(language_config)
                .map_err(|_| super::super::rejected("invalid staged language servers"))?;
            let mut library = (!servers.is_empty())
                .then(|| libraries::load_pinned("harness_opencode")?.allocate())
                .transpose()?;
            let mut index = 0;
            let (render, omitted) = opencode::project_lsp(
                &mut config,
                servers,
                native,
                library.as_mut(),
                !native_version,
                |warning| {
                    lsp_warning(plan, target, index, &warning);
                    index += 1;
                },
            )?;
            for name in omitted {
                plan.push(json!({"id":format!("lsp:{target}:{name}"), "kind":"lsp_server", "name":name,
                    "winner":"user", "omitted":true, "reason":"existing target configuration wins", "evidence":"generated"}));
            }
            if render {
                let data = opencode::pretty(&Value::Object(config), true)?;
                lsp_file(plan, target, profile.config_file, "lsp", data.as_bytes());
            }
        }
        _ => {}
    }
    Ok(())
}

fn grok_toml(seed: &Value) -> Result<String, Error> {
    use toml_edit::visit_mut::{self, VisitMut};
    #[derive(Default)]
    struct GrokToml {
        after_values: bool,
    }
    impl VisitMut for GrokToml {
        fn visit_document_mut(&mut self, document: &mut toml_edit::DocumentMut) {
            let root = document.as_table_mut();
            self.after_values = root.iter().any(|(_, item)| item.is_value());
            visit_mut::visit_table_mut(self, root);
        }

        fn visit_table_mut(&mut self, table: &mut toml_edit::Table) {
            // Go emits intermediate table headers and only separates tables after a value.
            table.set_implicit(false);
            table
                .decor_mut()
                .set_prefix(if self.after_values { "\n" } else { "" });
            self.after_values = table.iter().any(|(_, item)| item.is_value());
            visit_mut::visit_table_mut(self, table);
        }

        fn visit_array_mut(&mut self, array: &mut toml_edit::Array) {
            visit_mut::visit_array_mut(self, array);
            array.fmt();
        }

        fn visit_value_mut(&mut self, value: &mut toml_edit::Value) {
            if let Some(text) = value
                .as_str()
                .filter(|text| !text.contains('\'') && !text.chars().any(char::is_control))
            {
                // Go's TOML encoder uses literal strings when they need no escapes.
                let mut literal = format!("'{text}'")
                    .parse::<toml_edit::Value>()
                    .expect("TOML literal string");
                *literal.decor_mut() = value.decor().clone();
                *value = literal;
            } else {
                visit_mut::visit_value_mut(self, value);
            }
        }
    }
    let error = || super::super::rejected("encode Grok LSP configuration");
    let data = toml_edit::ser::to_string_pretty(seed).map_err(|_| error())?;
    let mut document = data
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| error())?;
    GrokToml::default().visit_document_mut(&mut document);
    Ok(document.to_string())
}

fn lsp_warning(plan: &mut Vec<Value>, target: &str, index: usize, reason: &str) {
    plan.push(
        json!({"id":format!("lsp-warning:{target}:{index}"),"kind":"lsp_omission","name":target,
        "winner":"omitted","omitted":true,"reason":reason,"evidence":"generated"}),
    );
}

fn lsp_file(plan: &mut Vec<Value>, target: &str, path: &str, scope: &str, data: &[u8]) {
    plan.push(
        json!({"id":format!("lsp-file:{target}:{path}"),"kind":"lsp_file","name":path,
        "output_path":path,"winner":"merged","evidence":"generated",
        "properties":{"target":target,"scope":scope,"rendered_digest":digest(data)}}),
    );
}

fn seed_shape(path: &Path, bytes: &[u8]) -> Result<Value, Error> {
    let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
    if path.extension().is_some_and(|ext| ext == "toml") {
        crate::cli::definition::document::decode_toml(text).map_err(Error::from)
    } else {
        if text.is_empty() {
            return Ok(Value::Null);
        }
        crate::cli::definition::mcp::parse_mcp_json(text.as_bytes())
            .ok_or_else(|| super::super::rejected("invalid JSON settings seed"))
    }
}

fn redact(value: &mut Value) {
    *value = match value {
        Value::Object(table) => {
            table.values_mut().for_each(redact);
            return;
        }
        Value::Array(values) => {
            values.iter_mut().for_each(redact);
            return;
        }
        Value::String(_) => "<redacted:string>".into(),
        Value::Number(_) => "<redacted:number>".into(),
        Value::Bool(_) => "<redacted:bool>".into(),
        Value::Null => "<redacted:null>".into(),
    };
}

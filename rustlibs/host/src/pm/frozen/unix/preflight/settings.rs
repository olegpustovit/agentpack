use super::{digest, json, Error, Value};
use crate::launch::files::read_regular;
use std::path::{Path, PathBuf};

pub(super) fn append(
    plan: &mut Vec<Value>,
    target: &str,
    workspace: &Path,
    mcp: Option<&super::mcp::Claude>,
) -> Result<(), Error> {
    let home =
        std::env::home_dir().ok_or_else(|| super::super::rejected("cannot find the user home"))?;
    if let Some(mcp) = mcp {
        plan.extend(mcp.warnings.iter().cloned());
    }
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
        let mut opencode_version = 0;
        let seed = if let Some(relative) = native {
            Some((home.join(relative), format!("~/{relative}")))
        } else if current == "opencode" {
            if let Ok(binary) = crate::launch::resolve_binary("OPENCODE_PATH", "opencode") {
                opencode_version =
                    crate::launch::opencode::major(binary.as_os_str(), workspace).unwrap_or(0);
            }
            let root = (opencode_version == 2)
                .then(|| std::env::var_os("OPENCODE_CONFIG_DIR"))
                .flatten()
                .filter(|root| !root.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::var_os("XDG_CONFIG_HOME")
                        .filter(|root| !root.is_empty())
                        .map_or_else(|| home.join(".config"), PathBuf::from)
                        .join("opencode")
                });
            let path = std::path::absolute(root.join("opencode.json"))
                .map_err(|error| error.to_string())?;
            let label = path.display().to_string();
            Some((path, label))
        } else {
            None
        };
        let mut native_config = Value::Null;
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
            }
            plan.push(
                json!({"id":format!("settings-seed:{current}"),"kind":"settings_seed",
                "name":label,"winner":"user_seed","evidence":"generated","properties":props}),
            );
        }
        if current == "claude" {
            let defaults;
            let settings = if let Some(mcp) = mcp {
                &mcp.settings
            } else {
                defaults = super::super::claude::settings_bytes();
                &defaults
            };
            plan.push(json!({"id":"settings:claude:agentpack-overlay","kind":"settings_file",
                "name":"agentpack-settings.json","output_path":"agentpack-settings.json",
                "winner":"agentpack_overlay","evidence":"generated","properties":{
                    "target":"claude","merge_order":["agentpack_attribution_policy","merged_mcp_allowlist"],
                    "rendered_digest":digest(settings),
                }}));
        } else if current == "grok" {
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
            let section = serde_json::to_string(plugins).map_err(|error| error.to_string())?;
            let encoded = crate::pm::go_json_escapes(&section);
            plan.push(json!({"id":"settings:grok:plugins","kind":"settings_section",
                "name":"plugins","output_path":"config.toml","winner":"agentpack_overlay","evidence":"generated",
                "properties":{"target":"grok","scope":"plugins",
                    "scope_digest":digest(encoded.as_bytes()).trim_start_matches("sha256:"),
                    "merge_order":["user ~/.grok/config.toml","enable agentpack-bundle while retaining enabled plugins"],
                }}));
        }
        if current == "claude" {
            if let Some(mcp) = mcp {
                plan.extend(mcp.artifacts.iter().cloned());
            }
        }
        append_empty_lsp(
            &mut language_configs,
            current,
            opencode_version,
            native_config,
        )?;
    }
    plan.extend(language_configs);
    Ok(())
}

fn append_empty_lsp(
    plan: &mut Vec<Value>,
    target: &str,
    version: u32,
    mut seed: Value,
) -> Result<(), Error> {
    match target {
        "claude" | "omp" => lsp_file(plan, target, ".lsp.json", "lsp", b"{}\n"),
        "grok" => {
            if seed.is_null() {
                seed = json!({});
            }
            let features = seed
                .as_object_mut()
                .expect("TOML seed is an object")
                .entry("features")
                .or_insert_with(|| json!({}));
            let tools = features
                .as_object_mut()
                .ok_or_else(|| {
                    super::super::rejected("plan LSP grok: features must be a TOML table")
                })?
                .entry("lsp_tools")
                .or_insert(Value::Bool(true));
            if *tools == Value::Bool(false) {
                lsp_warning(plan, target, "Grok user config already disables LSP tools");
            }
            let data = grok_toml(&seed)?;
            lsp_file(plan, target, "lsp.json", "lsp", b"{}\n");
            lsp_file(plan, target, "config.toml", "features", data.as_bytes());
        }
        "opencode" if seed["lsp"] == false => lsp_warning(
            plan,
            target,
            "OpenCode config disables LSP; skipped 0 language servers",
        ),
        "opencode" if !matches!(version, 1 | 2) => {
            let attribution = matches!(
                std::env::var("AGENTPACK_KEEP_ATTRIBUTION").as_deref(),
                Ok("true" | "1" | "yes")
            );
            if seed.is_null() {
                seed = if attribution {
                    json!({"$schema":"https://opencode.ai/config.json"})
                } else {
                    json!({})
                };
            }
            let config = seed
                .as_object_mut()
                .ok_or_else(|| super::super::rejected("invalid OpenCode settings seed"))?;
            if !attribution {
                let instructions = config.entry("instructions").or_insert_with(|| json!([]));
                if !instructions.is_array() {
                    *instructions = json!([]);
                }
                let instructions = instructions.as_array_mut().unwrap();
                let file = "agentpack-no-attribution.md";
                if !instructions.iter().any(|entry| entry == file) {
                    instructions.push(file.into());
                }
            }
            let section = config.entry("lsp").or_insert_with(|| json!({}));
            if !section.is_object() {
                *section = json!({});
            }
            let data = serde_json::to_string_pretty(&seed)
                .map_err(|_| super::super::rejected("encode OpenCode LSP configuration"))?;
            let data = crate::pm::go_json_escapes(&data) + "\n";
            lsp_file(plan, target, "opencode.json", "lsp", data.as_bytes());
        }
        _ => {}
    }
    Ok(())
}

fn grok_toml(seed: &Value) -> Result<String, Error> {
    use toml_edit::visit_mut::{self, VisitMut};
    struct LiteralStrings;
    impl VisitMut for LiteralStrings {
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
    LiteralStrings.visit_document_mut(&mut document);
    Ok(document.to_string())
}

fn lsp_warning(plan: &mut Vec<Value>, target: &str, reason: &str) {
    plan.push(
        json!({"id":format!("lsp-warning:{target}:0"),"kind":"lsp_omission","name":target,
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
        toml_edit::de::from_str(text)
            .map_err(|_| super::super::rejected("invalid TOML settings seed"))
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

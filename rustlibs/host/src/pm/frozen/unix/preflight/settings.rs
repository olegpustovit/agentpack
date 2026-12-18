use super::{digest, json, Error, Value};
use crate::launch::files::read_regular;
use std::path::{Path, PathBuf};

pub(super) fn append(plan: &mut Vec<Value>, target: &str) -> Result<(), Error> {
    let home =
        std::env::home_dir().ok_or_else(|| super::super::rejected("cannot find the user home"))?;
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
        let seed = if let Some(relative) = native {
            Some((home.join(relative), format!("~/{relative}")))
        } else if current == "opencode" {
            let root = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|root| !root.is_empty())
                .map_or_else(|| home.join(".config"), PathBuf::from);
            let path = std::path::absolute(root.join("opencode/opencode.json"))
                .map_err(|error| error.to_string())?;
            let label = path.display().to_string();
            Some((path, label))
        } else {
            None
        };
        let mut grok = Value::Null;
        if let Some((path, label)) = seed {
            let data = read_regular(&path)?;
            let mut props = json!({
                "source": label, "exists": data.is_some(),
                "merge_order": ["native user seed retained", "agentpack-owned sections overlaid"],
            });
            if let Some(bytes) = data {
                let mut shape = seed_shape(&path, &bytes)?;
                if current == "grok" {
                    grok = shape.clone();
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
            let settings = super::super::claude::settings_bytes();
            plan.push(json!({"id":"settings:claude:agentpack-overlay","kind":"settings_file",
                "name":"agentpack-settings.json","output_path":"agentpack-settings.json",
                "winner":"agentpack_overlay","evidence":"generated","properties":{
                    "target":"claude","merge_order":["agentpack_attribution_policy","merged_mcp_allowlist"],
                    "rendered_digest":digest(&settings),
                }}));
        } else if current == "grok" {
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
    }
    Ok(())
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
        crate::cli::definition::mcp::parse_jsonc(text)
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

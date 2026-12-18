use super::super::{mcp_stage, Lock, Manifest};
use super::{digest, json, Error, ModeSelection, Value};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{collections::BTreeMap, path::Path};

pub(super) struct Claude {
    pub(super) warnings: Vec<Value>,
    pub(super) settings: Vec<u8>,
    pub(super) artifacts: Vec<Value>,
}

pub(super) fn claude(
    workspace: &Path,
    manifest: &Manifest,
    lock: &Lock,
    mode: ModeSelection<'_>,
) -> Result<Option<Claude>, Error> {
    let mut entries = BTreeMap::new();
    let mut warnings = Vec::new();
    crate::cli::definition::mcp::merge_project(
        &mut entries,
        workspace,
        manifest.mcp.as_ref().unwrap_or(&Value::Null),
        mode.allows_authored_path(Path::new("mcp.json")),
        |name, reason| {
            warnings.push(json!({"id":format!("mcp-omission:{}", warnings.len()),
            "kind":"mcp_omission","name":name,"winner":"omitted","omitted":true,"reason":reason,"evidence":"generated"}))
        },
    );
    entries.retain(|name, _| mode.allows("mcp:", name));
    for (name, entry) in &mut entries {
        if !mcp_stage::native_server(entry) {
            return Ok(None);
        }
        if let Some((index, argument, record)) =
            crate::cli::definition::mcp::pinned_argument(name, &entry.server, &lock.mcp_servers)
        {
            if crate::launch::mcp::Spec::from_record(record, &entry.server)?.is_some() {
                return Ok(None);
            }
            entry.server["args"][index] = argument.into();
        }
    }
    let attribution = matches!(
        std::env::var("AGENTPACK_KEEP_ATTRIBUTION")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    );
    let config = json!({"servers": entries.iter_mut().map(|(name, entry)| (name.clone(), entry.server.take())).collect::<BTreeMap<_, _>>()});
    let mut library = crate::libraries::load_pinned("harness_claude")?.allocate()?;
    let Some(plan) = crate::launch::claude::plan_direct_mcp(&mut library, attribution, &config)?
    else {
        return Ok(Some(Claude {
            warnings,
            settings: super::super::claude::settings_bytes(),
            artifacts: Vec::new(),
        }));
    };
    let mut artifacts = Vec::new();
    for (name, entry) in &entries {
        let mut properties = json!({"target":"claude","source":entry.source});
        if let Some(warnings) = plan.warnings.get(name) {
            properties["warnings"] = json!(warnings);
            let dropped: Vec<_> = warnings
                .iter()
                .filter_map(|warning| {
                    let (_, fields) = warning.split_once(" has no setting for ")?;
                    fields.split_once("; ").map(|(fields, _)| fields)
                })
                .collect();
            if !dropped.is_empty() {
                properties["dropped_fields"] = json!(dropped);
            }
        }
        artifacts.push(
            json!({"id":format!("mcp:{name}:claude"),"kind":"mcp_server","name":name,
            "winner":entry.source,"properties":properties,"evidence":"generated"}),
        );
    }
    #[derive(Deserialize)]
    struct Config<'a> {
        #[serde(rename = "mcpServers", borrow)]
        servers: &'a RawValue,
    }
    let section: Config<'_> = serde_json::from_slice(&plan.config)
        .map_err(|_| super::super::rejected("invalid Claude MCP projection"))?;
    artifacts.push(json!({"id":"mcp-file:claude:.mcp.json","kind":"mcp_file","name":".mcp.json",
        "output_path":".mcp.json","winner":"merged","evidence":"generated","properties":{
            "target":"claude","scope":"mcpServers","scope_digest":digest(section.servers.get().as_bytes()).trim_start_matches("sha256:"),
            "merge_order":["plugin definitions","agentpack.toml",".agents/mcp.json"],
        }}));
    Ok(Some(Claude {
        warnings,
        settings: plan.settings,
        artifacts,
    }))
}

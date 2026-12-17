use std::{env, path::Path, process::ExitCode};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const OP_TERMINAL_PLAN: u32 = 4;
const OP_FROZEN_COMPANIONS: u32 = 12;
const OP_STAGE_MCP: u32 = 13;

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("Claude proxy is unavailable in the Rust host".into());
    }
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let mut library = crate::libraries::load_pinned("harness_claude")?.allocate()?;
    let prepared = prepare(
        &mut library,
        &definition,
        &workspace,
        mode,
        launch.strict_external,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=claude mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm
        );
    }
    let bundle = prepared.root.join("plugins/agentpack-bundle");
    let settings = crate::pm::frozen::claude_settings(&bundle)?;
    let mut args = vec![
        if launch.yolo {
            b"true".as_slice()
        } else {
            b"false"
        },
        b"1",
        bundle.as_os_str().as_encoded_bytes(),
    ];
    args.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_TERMINAL_PLAN, &args, 1 << 20)?;
    if status != ap_abi::ERR_OK {
        return Err(format!("Claude terminal plan failed: status {status}"));
    }
    let Some(arguments) = plan.strip_prefix(b"plan\0--settings\0\0") else {
        return Err("invalid Claude terminal plan".into());
    };
    let mut command = super::process::command("Claude", "CLAUDE_CODE_PATH", "claude", &workspace)?;
    let _signals = super::process::Signals::install()?;
    let child = command
        .arg("--settings")
        .arg(settings)
        .args(super::process::arguments(arguments))
        .spawn()
        .map_err(|error| format!("start Claude: {error}"))?;
    let status = super::presence::wait(child, &workspace, "claude")?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

pub(super) fn prepare(
    library: &mut crate::libraries::Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
) -> Result<crate::pm::frozen::Prepared, String> {
    let (attribution, companions) = companions(library)?;
    crate::pm::frozen::prepare_claude(
        definition,
        workspace,
        mode,
        strict_external,
        &companions,
        |bundle, mcp| stage_direct_mcp(library, bundle, attribution, mcp),
    )
}

pub(super) fn companions(
    library: &mut crate::libraries::Handle,
) -> Result<(bool, Vec<u8>), String> {
    let keep_attribution = matches!(
        env::var("AGENTPACK_KEEP_ATTRIBUTION")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    );
    let (status, [companions]) = library.invoke(
        OP_FROZEN_COMPANIONS,
        &[if keep_attribution { b"true" } else { b"false" }],
        4096,
    )?;
    if status != ap_abi::ERR_OK {
        return Err(format!("Claude staging companions failed: status {status}"));
    }
    Ok((keep_attribution, companions))
}

#[derive(Deserialize, Serialize)]
struct LocalServer {
    command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
}

fn stage_direct_mcp(
    library: &mut crate::libraries::Handle,
    bundle: &Path,
    attribution: bool,
    mcp: &Value,
) -> Result<(), String> {
    let Some(entries) = mcp.get("servers").and_then(Value::as_object) else {
        return Ok(());
    };
    if entries.is_empty() {
        return Ok(());
    }
    let mut servers = Map::new();
    let mut local = std::collections::BTreeMap::new();
    for (name, server) in entries {
        let disabled = mcp["enabled"]
            .get(name)
            .and_then(Value::as_bool)
            .map_or_else(
                || server["disabled"].as_bool().unwrap_or(false),
                |enabled| !enabled,
            );
        if disabled {
            continue;
        }
        if server.get("url").is_some()
            || server.get("oauth").is_some()
            || server["credential"]
                .as_str()
                .is_some_and(|credential| !credential.is_empty())
            || server.get("type").is_some_and(|kind| kind != "stdio")
        {
            return Err(format!(
                "Claude MCP server {name:?} requires an unsupported connection or transport"
            ));
        }
        let config: LocalServer = serde_json::from_value(server.clone())
            .map_err(|_| format!("invalid MCP command configuration for {name:?}"))?;
        if config.command.is_empty() {
            return Err(format!("MCP server {name:?} requires a command"));
        }
        let mut projection =
            serde_json::to_value(&config).map_err(|_| "encode Claude MCP config")?;
        let object = projection.as_object_mut().unwrap();
        if object.remove("cwd").is_some() {
            eprintln!(
                "agentpack: MCP server {name}: Claude Code has no setting for a working directory (cwd); the server is staged for it without it"
            );
        }
        if server.get("type").is_some() {
            object.insert("type".into(), "stdio".into());
        }
        local.insert(name, config);
        servers.insert(name.clone(), projection);
    }
    let names = serde_json::to_string_pretty(&servers.keys().collect::<Vec<_>>())
        .map_err(|_| "encode Claude MCP allowlist")?;
    let servers = serde_json::to_string_pretty(&servers).map_err(|_| "encode Claude MCP config")?;
    let names = crate::pm::go_json_escapes(&names);
    let servers = crate::pm::go_json_escapes(&servers);
    let (status, [data]) = library.invoke(
        OP_STAGE_MCP,
        &[
            if attribution { b"true" } else { b"false" },
            names.as_bytes(),
            servers.as_bytes(),
        ],
        1 << 20,
    )?;
    let invalid_response = || "invalid Claude MCP staging response".to_owned();
    let mut files = data
        .strip_prefix(b"mcp\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or_else(invalid_response)?
        .splitn(2, |byte| *byte == 0);
    let settings = files.next().unwrap();
    let config = files.next().ok_or_else(invalid_response)?;
    std::fs::write(bundle.join("agentpack-settings.json"), settings)
        .and_then(|()| std::fs::write(bundle.join(".mcp.json"), config))
        .map_err(|error| format!("stage Claude MCP configuration: {error}"))?;
    if !local.is_empty() {
        let value = serde_json::to_string(&std::collections::BTreeMap::from([("claude", local)]))
            .map_err(|_| "encode Claude code-mode MCP config")?;
        super::files::write_private(
            &bundle.join("mcp-code-servers.json"),
            crate::pm::go_json_escapes(&value).as_bytes(),
        )?;
    }
    Ok(())
}

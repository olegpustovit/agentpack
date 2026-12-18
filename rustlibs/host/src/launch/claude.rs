mod proxy;

use std::{env, path::Path, process::ExitCode};

use serde_json::{Map, Value};

const OP_TERMINAL_PLAN: u32 = 4;
const OP_FROZEN_COMPANIONS: u32 = 12;
const OP_STAGE_MCP: u32 = 13;

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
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
    let proxy = launch
        .proxy
        .then(|| proxy::Proxy::start(&definition))
        .transpose()?;
    if let Some(proxy) = &proxy {
        proxy.apply(&mut command, launch.debug);
    }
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

pub(super) fn stage_direct_mcp(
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
    let mut code = std::collections::BTreeMap::new();
    for (name, server) in entries {
        if super::mcp::disabled(mcp, name, server) == Some(true) {
            continue;
        }
        if let Some(remote) = super::mcp::RemoteServer::parse(name, server)? {
            let mut projection = serde_json::json!({"url": remote.url, "type": remote.kind.as_deref().unwrap_or("http")});
            if !remote.headers.is_empty() {
                projection["headers"] = serde_json::json!(remote.headers);
            }
            if let Some(oauth) = &remote.oauth {
                let mut client = Map::new();
                for (field, value) in [("clientId", &oauth.client_id), ("authServerMetadataUrl", &oauth.metadata_url)] {
                    if !value.is_empty() {
                        client.insert(field.into(), Value::String(value.clone()));
                    }
                }
                if oauth.callback_port != 0 {
                    client.insert("callbackPort".into(), oauth.callback_port.into());
                }
                if let Some(scopes) = oauth.scopes.as_ref().filter(|scopes| !scopes.is_empty()) {
                    client.insert("scopes".into(), scopes.join(" ").into());
                }
                if !oauth.client_secret.is_empty() {
                    eprintln!("agentpack: MCP server {name}: Claude Code has no setting for an OAuth client secret in the file (set MCP_CLIENT_SECRET or use claude mcp add --client-secret); the server is staged for it without it");
                }
                if !client.is_empty() {
                    projection["oauth"] = client.into();
                }
            }
            if let Some(server) = remote.code() {
                code.insert(name, server);
            }
            servers.insert(name.clone(), projection);
            continue;
        }
        let config = super::mcp::local_server(name, server)?;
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
        code.insert(name, config.into());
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
    super::mcp::write_code_servers(bundle, "claude", code)
}

#[cfg(unix)]
pub(super) fn stage_guidance(bundle: &std::path::Path, guidance: &str) -> Result<(), String> {
    use serde_json::{Value, json};
    let guidance_path = bundle.join("_agentpack/guidance.md");
    let hooks_path = bundle.join("hooks/hooks.json");
    for path in [&guidance_path, &hooks_path] {
        std::fs::create_dir_all(path.parent().ok_or("invalid Claude guidance path")?).map_err(|error| error.to_string())?;
    }
    super::files::write_private(&guidance_path, guidance.as_bytes())?;
    let bytes = super::files::read_regular(&hooks_path)?;
    let mut settings: Value = match bytes {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| "invalid staged Claude hooks")?,
        None => json!({"hooks":{}}),
    };
    let hooks = settings["hooks"].as_object_mut().ok_or("invalid staged Claude hooks")?;
    let start = hooks.entry("SessionStart").or_insert_with(|| json!([])).as_array_mut().ok_or("invalid staged Claude SessionStart")?;
    start.retain(|group| !group.to_string().contains(" hook-exec inject-guidance "));
    let quote = |word: &str| format!("'{}'", word.replace('\'', "'\\''"));
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let command = format!("{} hook-exec inject-guidance --target claude --event SessionStart --file {}",
        quote(executable.to_str().ok_or("invalid hook executable")?), quote(guidance_path.to_str().ok_or("invalid guidance file path")?));
    start.push(json!({"hooks":[{"type":"command","command":command}]}));
    let data = serde_json::to_string_pretty(&settings).map_err(|_| "encode Claude guidance hook")?;
    super::files::write_private(&hooks_path, crate::pm::go_json_escapes(&data).as_bytes())
}

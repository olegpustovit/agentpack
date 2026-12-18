mod proxy;

use std::{collections::BTreeMap, env, path::Path, process::ExitCode};

use serde_json::{json, Map, Value};

const OP_TERMINAL_PLAN: u32 = 4;
const OP_TERMINAL_SESSION: u32 = 10;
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
    if let Some(code) = launch.strict_refusal(mode) {
        return Ok(code);
    }
    let bundle = prepared.root.join("plugins/agentpack-bundle");
    let settings = terminal_settings(&mut library, &bundle)?;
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

fn terminal_settings(library: &mut crate::libraries::Handle, bundle: &Path) -> Result<String, String> {
    let data = crate::pm::frozen::claude_settings(bundle)?;
    let mut settings: Map<String, Value> = serde_json::from_str(&data)
        .map_err(|error| format!("parse staged Claude settings: {error}"))?;
    let session = env::var_os("AGENTPACK_SESSION_ID").filter(|id| !id.is_empty());
    let Some(session) = session.filter(|_| env::var_os("AGENTPACK_SESSION_WORKER").as_deref() == Some("1".as_ref())) else {
        return Ok(data);
    };
    let executable = env::current_exe().map_err(|error| format!("locate terminal hook executable: {error}"))?;
    let (status, [plan]) = library.invoke(OP_TERMINAL_SESSION, &[], 4096)?;
    let plan = std::str::from_utf8(&plan).map_err(|_| "invalid Claude terminal session plan")?;
    let mut fields = plan.split('\0');
    let resume = fields.next().filter(|flag| !flag.is_empty());
    let timeout = fields.next().and_then(|field| field.parse::<u64>().ok()).filter(|timeout| *timeout > 0);
    let payload: Vec<_> = fields.collect();
    let groups = payload.chunks_exact(3);
    let (Some(_), Some(timeout)) = (resume, timeout) else {
        return Err("invalid Claude terminal session plan".into());
    };
    if status != ap_abi::ERR_OK || groups.len() == 0 || !groups.remainder().is_empty() {
        return Err("invalid Claude terminal session plan".into());
    }
    let hooks = settings.entry("hooks").or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    for fields in groups {
        let [event, matcher, state] = fields else { unreachable!() };
        let mut command = Vec::new();
        ap_abi::output::shell_word(&mut command, executable.as_os_str().as_encoded_bytes());
        command.extend_from_slice(b" hook-exec session-state --target claude --session ");
        ap_abi::output::shell_word(&mut command, session.as_encoded_bytes());
        command.extend_from_slice(b" --state ");
        ap_abi::output::shell_word(&mut command, state.as_bytes());
        let command = String::from_utf8(command).map_err(|_| "invalid Claude terminal session command")?;
        let mut group = json!({"hooks": [{"type": "command", "command": command, "timeout": timeout}]});
        if !matcher.is_empty() {
            group["matcher"] = (*matcher).into();
        }
        let event = &mut hooks[*event];
        if !event.is_array() {
            *event = json!([]);
        }
        event.as_array_mut().unwrap().push(group);
    }
    let settings = serde_json::to_string(&settings).map_err(|error| format!("encode Claude terminal settings: {error}"))?;
    Ok(crate::pm::go_json_escapes(&settings))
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
    let Some(plan) = plan_direct_mcp(library, attribution, mcp)? else { return Ok(()) };
    for (name, field) in &plan.projection.omissions {
        eprintln!("warning: {}", mcp_warning(name, field));
    }
    std::fs::write(bundle.join("agentpack-settings.json"), &plan.settings)
        .and_then(|()| std::fs::write(bundle.join(".mcp.json"), &plan.config))
        .map_err(|error| format!("stage Claude MCP configuration: {error}"))?;
    super::mcp::write_code_servers(bundle, "claude", plan.projection.code, mcp)
}

pub(crate) struct McpPlan<'a> {
    pub(crate) settings: Vec<u8>,
    pub(crate) config: Vec<u8>,
    pub(crate) projection: McpProjection<'a>,
}

pub(crate) fn plan_direct_mcp<'a>(
    library: &mut crate::libraries::Handle,
    attribution: bool,
    mcp: &'a Value,
) -> Result<Option<McpPlan<'a>>, String> {
    let Some(projection) = project_mcp(mcp)? else { return Ok(None) };
    let names = serde_json::to_string_pretty(&projection.servers.keys().collect::<Vec<_>>())
        .map_err(|_| "encode Claude MCP allowlist")?;
    let servers = serde_json::to_string_pretty(&projection.servers).map_err(|_| "encode Claude MCP config")?;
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
    Ok(Some(McpPlan {
        settings: settings.to_vec(), config: config.to_vec(), projection,
    }))
}

pub(crate) struct McpProjection<'a> {
    servers: Map<String, Value>,
    code: BTreeMap<&'a String, super::mcp::CodeServer>,
    pub(crate) omissions: BTreeMap<&'a str, &'static str>,
}

pub(crate) fn mcp_warning(name: &str, field: &str) -> String {
    format!("MCP server {name}: Claude Code has no setting for {field}; the server is staged for it without it")
}

pub(crate) fn project_mcp(mcp: &Value) -> Result<Option<McpProjection<'_>>, String> {
    let Some(entries) = mcp.get("servers").and_then(Value::as_object) else {
        return Ok(None);
    };
    if entries.is_empty() {
        return Ok(None);
    }
    let mut servers = Map::new();
    let mut code = BTreeMap::new();
    let mut omissions = BTreeMap::new();
    for (name, server) in entries {
        if super::mcp::disabled(mcp, name, server) == Some(true) {
            continue;
        }
        if let Some(remote) = super::mcp::RemoteServer::parse(name, server)? {
            let mut projection = serde_json::json!({"url": remote.url, "type": remote.kind.as_deref().unwrap_or("http")});
            if !remote.args.is_empty() {
                projection["args"] = serde_json::json!(remote.args);
            }
            if !remote.env.is_empty() {
                projection["env"] = serde_json::json!(remote.env);
            }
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
                    omissions.insert(name.as_str(), "an OAuth client secret in the file (set MCP_CLIENT_SECRET or use claude mcp add --client-secret)");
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
            omissions.insert(name.as_str(), "a working directory (cwd)");
        }
        for key in ["type", "url"] {
            if let Some(value) = server[key].as_str() {
                object.insert(key.into(), value.into());
            }
        }
        code.insert(name, config.into());
        servers.insert(name.clone(), projection);
    }
    Ok(Some(McpProjection { servers, code, omissions }))
}

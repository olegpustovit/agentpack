use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

use crate::libraries::{self, Handle};
use serde_json::{json, Value};

const OP_LAUNCH: u32 = 7;
const OP_STAGE_COMPANION: u32 = 10;
const OP_STAGE_MCP: u32 = 11;
const OP_STAGE_REMOTE_MCP: u32 = 12;

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("--proxy requires claude".into());
    }
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let mut library = libraries::load_pinned("harness_omp")?.allocate()?;
    let prepared = prepare(
        &mut library,
        &definition,
        &workspace,
        mode,
        launch.strict_external,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=omp mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm,
        );
    }
    if let Some(code) = launch.strict_refusal(mode) {
        return Ok(code);
    }
    let overlay = libraries::agentpack_home()
        .map(|home| home.join("omp/settings.yml"))
        .filter(|file| file.metadata().is_ok())
        .unwrap_or_default();
    let bundle = prepared.root.join("omp");
    let mut fields = vec![
        b"terminal".as_slice(),
        bundle.as_os_str().as_encoded_bytes(),
        overlay.as_os_str().as_encoded_bytes(),
        if launch.yolo { b"true" } else { b"false" },
    ];
    fields.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_LAUNCH, &fields, 1 << 20)?;
    let arguments = plan
        .strip_prefix(b"plan\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid OMP terminal plan")?;
    let mut command = super::process::command("OMP", "OMP_PATH", "omp", &workspace)?;
    let _signals = super::process::Signals::install()?;
    let child = command
        .args(super::process::arguments(arguments))
        .spawn()
        .map_err(|error| format!("start OMP: {error}"))?;
    let status = super::presence::wait(child, &workspace, "omp")?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

pub(super) fn prepare(
    library: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
) -> Result<crate::pm::frozen::Prepared, String> {
    let inherited = config_inputs(workspace)?;
    crate::pm::frozen::prepare_omp(
        definition,
        workspace,
        mode,
        strict_external,
        &inherited,
        |root, mcp| {
            write_companions(library, root)?;
            if let Some(mcp) = mcp {
                write_mcp(library, root, mcp)?;
            }
            Ok(())
        },
    )
}

pub(super) fn write_mcp(library: &mut Handle, root: &Path, mcp: &Value) -> Result<(), String> {
    let Some(projection) = project_mcp(library, mcp, |name, fields| {
        eprintln!("warning: {}", super::mcp::omission_warning("OMP", name, fields));
    })? else {
        return Ok(());
    };
    super::files::write_private(&root.join(".mcp.json"), &projection.config)?;
    let stage = root.parent().ok_or("missing OMP staging generation")?;
    super::mcp::write_code_servers(&stage.join("plugins/agentpack-bundle"), "omp", projection.code, mcp)
}

pub(crate) fn project_mcp<'a>(
    library: &mut Handle,
    mcp: &'a Value,
    mut omit: impl FnMut(&'a str, &[&'static str]),
) -> Result<Option<super::mcp::JsonProjection<'a>>, String> {
    let Some(entries) = mcp.get("servers").and_then(Value::as_object) else {
        return Ok(None);
    };
    if entries.is_empty() {
        return Ok(None);
    }
    let any_remote = entries.values().any(|server| server["url"].is_string());
    let mut tokens = Vec::new();
    let mut code = std::collections::BTreeMap::new();
    for (name, server) in entries {
        let enabled = super::mcp::disabled(mcp, name, server).map(|disabled| !disabled);
        let mut fields = [None, None, None, enabled.map(|enabled| json!(enabled)), None,
            None, None, server.get("type").cloned(), None];
        let code_server = if let Some(remote) = super::mcp::RemoteServer::parse(name, server)? {
            fields[0] = (!remote.args.is_empty()).then(|| json!(remote.args));
            fields[4] = (!remote.env.is_empty()).then(|| json!(remote.env));
            fields[5] = (!remote.headers.is_empty()).then(|| json!(remote.headers));
            if let Some(oauth) = &remote.oauth {
                let mut client = oauth.json_client();
                if oauth.callback_port != 0 {
                    client.insert("callbackPort".into(), oauth.callback_port.into());
                }
                fields[6] = (!client.is_empty()).then(|| client.into());
                if !oauth.metadata_url.is_empty() {
                    omit(name, &["an OAuth metadata URL"]);
                }
            }
            fields[7].get_or_insert_with(|| json!("http"));
            fields[8] = Some(json!(remote.url));
            remote.code()
        } else {
            let local = super::mcp::local_server(name, server)?;
            fields[0] = (!local.args.is_empty()).then(|| json!(local.args));
            fields[1] = Some(json!(local.command));
            fields[2] = local.cwd.as_ref().map(|cwd| json!(cwd));
            fields[4] = (!local.env.is_empty()).then(|| json!(local.env));
            fields[8] = server["url"].as_str().map(|url| json!(url));
            Some(local.into())
        };
        tokens.push(crate::pm::go_json_escapes(&json!(name).to_string()));
        let indices: &[usize] = if any_remote { &[0, 1, 2, 3, 4, 5, 6, 7, 8] } else { &[0, 1, 2, 3, 4, 7] };
        for &index in indices {
            let token = fields[index].as_ref().map(serde_json::to_string_pretty).transpose()
                .map_err(|_| "encode OMP MCP config")?.unwrap_or_default();
            tokens.push(crate::pm::go_json_escapes(&token));
        }
        if enabled != Some(false) {
            code.extend(code_server.map(|server| (name, server)));
        }
    }
    let tokens = tokens.iter().map(|token| token.as_bytes()).collect::<Vec<_>>();
    let op = if any_remote { OP_STAGE_REMOTE_MCP } else { OP_STAGE_MCP };
    let (status, [data]) = library.invoke(op, &tokens, 1 << 20)?;
    let data = data.strip_prefix(b"plan\0").filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid OMP MCP staging response")?;
    Ok(Some(super::mcp::JsonProjection { config: data.to_vec(), code, shadowed: Default::default() }))
}

pub(super) fn write_companions(library: &mut Handle, root: &Path) -> Result<(), String> {
    let files = [
        (".claude-plugin/plugin.json", b"manifest".as_slice(), 0o644),
        (".omp-plugin/plugin.json", b"manifest".as_slice(), 0o644),
    ];
    super::write_companions(library, OP_STAGE_COMPANION, root, &files)?;
    let guidance = super::staging::take_guidance(root)?;
    let keep_attribution = super::keep_attribution();
    let Some(mut guidance) = guidance else {
        return if keep_attribution {
            Ok(())
        } else {
            super::write_companions(library, OP_STAGE_COMPANION, root, &[
                ("rules/agentpack-guidance.md", b"attribution", 0o644),
            ])
        };
    };
    if !keep_attribution {
        let (status, [data]) = library.invoke(OP_STAGE_COMPANION, &[b"attribution"], 16 << 10)?;
        let (_, attribution, _) = std::str::from_utf8(&data).ok()
            .filter(|_| status == ap_abi::ERR_OK)
            .and_then(super::staging::guidance_parts)
            .ok_or("invalid OMP attribution guide")?;
        guidance = format!("{}\n\n{guidance}", attribution.trim());
    }
    let output = root.join("rules/agentpack-guidance.md");
    let existing = super::files::read_regular(&output)?;
    let existing = existing.as_deref().unwrap_or(b"---\nalwaysApply: true\n---\n");
    let base = std::str::from_utf8(existing).map_err(|_| "invalid OMP guidance")?;
    super::staging::write_guidance(&output, base, &guidance)
}

pub(super) fn config_inputs(workspace: &Path) -> Result<Vec<PathBuf>, String> {
    let home = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or("cannot find the user home")?;
    let config = env::var_os("PI_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| ".omp".into());
    let mut root = home.join(
        Path::new(&config)
            .strip_prefix("/")
            .unwrap_or(Path::new(&config)),
    );
    let profile = env::var_os("OMP_PROFILE")
        .or_else(|| env::var_os("PI_PROFILE"))
        .unwrap_or_default();
    if !profile.is_empty() && Path::new(&profile).file_name() == Some(&profile) {
        root = root.join("profiles").join(&profile);
    }
    let mut roots = vec![root.join("agent")];
    if profile.is_empty() {
        if let Some(dir) = env::var_os("PI_CODING_AGENT_DIR").filter(|dir| !dir.is_empty()) {
            roots.push(workspace.join(dir));
        }
    }
    roots.extend([
        home.join(".claude"),
        home.join(".codex"),
        home.join(".agents"),
    ]);
    for dir in workspace.ancestors() {
        roots.push(dir.join(".omp"));
        if dir.join(".git").exists() || dir == home {
            break;
        }
    }
    let mut files = Vec::new();
    for root in roots {
        files.extend(
            [
                "config.yml",
                "config.yaml",
                "settings.json",
                "models.yml",
                "models.yaml",
                "mcp.json",
                ".mcp.json",
                "lsp.json",
                ".lsp.json",
                "AGENTS.md",
                "RULES.md",
                "SYSTEM.md",
                "SYSTEM_TEMPLATE.md",
                "APPEND_SYSTEM.md",
                "skills",
                "agents",
                "commands",
                "rules",
                "hooks",
                "extensions",
                "tools",
                "prompts",
                "instructions",
            ]
            .map(|name| root.join(name)),
        );
    }
    if let Some(configs) = env::var_os("PI_CONFIG_FILES").filter(|value| !value.is_empty()) {
        files.extend(env::split_paths(&configs).map(|path| workspace.join(path)));
    }
    Ok(files)
}

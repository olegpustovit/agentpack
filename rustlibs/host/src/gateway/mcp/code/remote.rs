use super::*;
use crate::gateway::worker::conversation::exec::{file::FileOp, shell};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Command {
    cmd: String,
    cwd: Option<PathBuf>,
    timeout_ms: Option<u64>,
    project: Option<String>,
    file: Option<FileOp>,
    #[serde(rename = "cell")]
    _cell: Option<String>,
    #[serde(rename = "node")]
    _node: Option<String>,
    #[serde(rename = "machine")]
    _machine: Option<String>,
}

pub(in crate::gateway) fn serve(g: &mut Gateway, mut request: Request, call: &Call) {
    if !matches!(call.caller, Caller::Peer { account: true, .. }) {
        return call.finish(
            request,
            Err((403, "commands run here only for a chat on another machine")),
        );
    }
    let mut raw = Vec::new();
    if request
        .as_reader()
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut raw)
        .is_err()
        || raw.len() > BODY_LIMIT as usize
    {
        return call.finish(request, Err((400, "invalid request")));
    }
    let Ok(command) = serde_json::from_slice::<Command>(&raw) else {
        return call.finish(request, Err((400, "invalid request")));
    };
    let path = match command.cwd.as_deref().filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) if dir.is_absolute() => dir.to_path_buf(),
        Some(_) => {
            return call.finish(
                request,
                Err((409, "cwd must be an absolute path on this machine")),
            );
        }
        None => match recent(g, command.project.as_deref().unwrap_or_default()) {
            Ok(Some(dir)) => dir,
            Ok(None) => return call.finish(request, Err((409, "pass cwd"))),
            Err(failure) => return call.finish(request, Err(failure)),
        },
    };
    let target = unique_header(&request, "X-Agentpack-Exec-Harness")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
        .unwrap_or("claude")
        .to_owned();
    let harness = match target.as_str() {
        "agy" => "agy/agentpack-bundle",
        "claude" => "plugins/agentpack-bundle",
        "codex" => "codex-home",
        "agent" | "cursor" => "cursor/agentpack-bundle",
        "grok" => "grok/agentpack-bundle",
        "omp" => "omp",
        "opencode" => "opencode",
        _ => return call.finish(request, Err((400, "unknown harness"))),
    };
    let mode = unique_header(&request, "X-Agentpack-Exec-Mode")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_owned();
    let Some(slot) = worker_conversation::DispatchSlot::take(&g.mcp.active, MAX_ACTIVE) else {
        return call.finish(request, Err((503, "too many running commands")));
    };
    let home = g.archive.home.to_path_buf();
    let parent = unique_header(&request, "traceparent")
        .ok()
        .flatten()
        .unwrap_or_default()
        .to_owned();
    let header = |name| unique_header(&request, name).ok().flatten().unwrap_or_default().to_owned();
    let (user, session) = (header("X-Agentpack-User"), header("X-Agentpack-Exec-Session"));
    let grants: BTreeSet<String> = serde_json::from_str(&header("X-Agentpack-Exec-Secrets")).unwrap_or_default();
    let logs = g.logs.hook.logs();
    if std::thread::Builder::new()
        .name("remote-code-command".into())
        .spawn(move || {
            let _slot = slot;
            let mut event = crate::state::obs::Event::new(
                &logs.node,
                "gateway",
                "gateway.code_cell",
                "remote_exec",
                &parent,
            );
            let secrets = if session.is_empty() { Ok(BTreeMap::new()) } else { vault_env(&home, &session, &grants, &user) };
            let secrets = secrets.unwrap_or_else(|_| {
                let mut failed = crate::state::obs::Event::new(&logs.node, "gateway", "gateway.code_cell", "remote_exec_env", &parent);
                failed.fail("could not read the chat's Vault secrets");
                logs.record(failed);
                BTreeMap::new()
            });
            let result = run(&request, &home, &path, &target, harness, &mode, command, secrets);
            let reply = match result {
                Ok(value) => add(
                    Response::from_data(value.to_string() + "\n"),
                    "Content-Type",
                    "application/json",
                ),
                Err(message) => {
                    event.status = 409;
                    event.fail("remote shell request failed");
                    error(409, &message)
                }
            };
            logs.record(event);
            let _ = request.respond(secure_headers(reply, true));
        })
        .is_err()
    {
        g.logs.hook.fail_msg("could not start remote shell request");
    }
}

fn recent(g: &mut Gateway, project: &str) -> Result<Option<PathBuf>, Failure> {
    if project.is_empty() {
        return Ok(None);
    }
    let mut result = None;
    bound_rows(g.db, DB_PREPARE, b"SELECT directory FROM sessions WHERE directory<>'' AND hidden=0 AND transport<>'shell' AND node_id=(SELECT node_id FROM local_node WHERE id=1) ORDER BY last_used DESC,id DESC", &[],1, |row| {
        let dir = PathBuf::from(db_string(row)?);
        if result.is_none() && dir.file_name().is_some_and(|name|name == project) { result = Some(dir); }
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    Ok(result)
}

/// The chat's agent secrets and named grants, masked in output like the chat machine's own commands.
fn vault_env(home: &Path, session: &str, grants: &BTreeSet<String>, user: &str) -> Result<BTreeMap<String, String>, Failure> {
    let mut db = crate::gateway::sessions::connection().map_err(|_| UNAVAILABLE)?;
    let grants = Some(grants).filter(|ids| !ids.is_empty());
    let (mut env, masked, _) = crate::gateway::credentials::mcp::session_env(&mut db, home, session, false, false, grants, Some(user))?;
    if !masked.is_empty() {
        env.insert("AGENTPACK_MASKED_ENV".into(), masked.into_iter().collect::<Vec<_>>().join(","));
    }
    Ok(env)
}

#[allow(clippy::too_many_arguments)]
fn run(
    request: &Request,
    home: &Path,
    path: &Path,
    target: &str,
    harness: &str,
    mode: &str,
    command: Command,
    secrets: BTreeMap<String, String>,
) -> Result<Value, String> {
    let socket = request.upgrade_socket().ok();
    if let Some(socket) = &socket {
        socket
            .set_read_timeout(Some(Duration::from_millis(15)))
            .map_err(|e| e.to_string())?;
    }
    let resolved = path
        .canonicalize()
        .map_err(|e| format!("start shell: {e}"))?;
    let (git, definition) = projects::checkout::definition(&resolved);
    let definition = definition.or(git).unwrap_or(&resolved);
    let (specs, _lease) = hooks(home, definition, mode, target, harness)?;
    if let Some(file) = &command.file {
        if let Some(specs) = &specs {
            file.pre(&resolved, specs, target, "")
                .map_err(|e| e.to_string())?;
        }
        if !shell::alive(socket.as_ref()) {
            return Err("context canceled".into());
        }
        return file
            .run(&resolved, specs.as_deref(), target, "")
            .map(|(value, _)| value)
            .map_err(|e| e.to_string());
    }
    if let Some(specs) = &specs {
        crate::launch::hook::code_command(
            specs,
            target,
            "PreToolUse",
            &resolved,
            "",
            ("Bash", json!({"command":command.cmd})),
            None,
        )?;
    }
    let mut env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    env.extend(secrets);
    let timeout = Duration::from_millis(
        command
            .timeout_ms
            .filter(|ms| *ms != 0)
            .unwrap_or(240_000)
            .min(240_000),
    );
    let result = shell::run(&resolved, &env, &command.cmd, timeout, || {
        shell::alive(socket.as_ref())
    })
    .map_err(|e| e.to_string())?;
    if let Some(specs) = &specs {
        let _ = crate::launch::hook::code_command(
            specs,
            target,
            "PostToolUse",
            &resolved,
            "",
            ("Bash", json!({"command":command.cmd})),
            Some(&result),
        );
    }
    Ok(result)
}

#[cfg(unix)]
fn hooks(
    home: &Path,
    dir: &Path,
    mode: &str,
    target: &str,
    harness: &str,
) -> Result<(Option<PathBuf>, Option<crate::launch::files::LockedFile>), String> {
    let digest = Sha256::digest(dir.as_os_str().as_encoded_bytes());
    let hash: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    let state = home.join("projects").join(&hash);
    let root = std::env::var_os("AGENTPACK_STAGING_ROOT").map_or_else(
        || crate::libraries::staging_parent().join(format!("agentpack-{hash}")),
        |p| PathBuf::from(p).join("projects").join(&hash),
    );
    let modes = root.join("modes");
    let mode = crate::cli::definition::mode_component(mode);
    let published = crate::pm::frozen::lease_published(&modes, &state, &mode)?;
    let (stage, lease) = match published {
        Some((root, lease)) => (root, Some(lease)),
        None => (modes.join(&mode), None),
    };
    let stage = stage.join(harness);
    let target_component = crate::cli::definition::mode_component(target);
    if !stage.is_dir()
        && state
            .join(format!("launch-sync-{mode}.{target_component}.state"))
            .exists()
    {
        // Another harness owns the published generation: run the command without staged hooks rather than refuse it.
        return Ok((None, lease));
    }
    let path = stage.join(if target == "opencode" {
        "agentpack-hooks/assets"
    } else {
        "hooks/_packages"
    });
    Ok((Some(path), lease))
}

#[cfg(windows)]
fn hooks(
    _: &Path,
    _: &Path,
    _: &str,
    _: &str,
    _: &str,
) -> Result<(Option<PathBuf>, Option<()>), String> {
    Err("remote Code-mode hooks are unavailable on this platform".into())
}

use crate::gateway::worker::conversation::cache;
#[cfg(target_os = "linux")]
pub(crate) mod gateway;

use crate::libraries::{self, Handle};
use ap_abi::ERR_OK;
use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const OP_SESSION_METHOD: u32 = 3;
const OP_SESSION_TOOLS: u32 = 6;
const OP_SESSION_PLUGINS: u32 = 9;
const OP_BOOTSTRAP: u32 = 11;
const CAP_BOOTSTRAP: u64 = 1 << (OP_BOOTSTRAP - 1);
const MAX_FRAME: u64 = 64 << 20;

pub(crate) fn run(args: &[OsString]) -> Result<(), String> {
    let [claude, plugins, flags @ ..] = args else {
        return Err("expected claude-acp <claude-executable> <staged-plugins> [--code-mode] [--replace-subagents]".into());
    };
    if flags
        .iter()
        .any(|flag| flag != "--code-mode" && flag != "--replace-subagents")
    {
        return Err("unknown claude-acp option".into());
    }
    let code_mode = flags.iter().any(|flag| flag == "--code-mode");
    let replace_subagents = flags.iter().any(|flag| flag == "--replace-subagents");
    let claude =
        fs::canonicalize(claude).map_err(|error| format!("resolve Claude executable: {error}"))?;
    if !claude.is_file() {
        return Err("Claude executable is not a regular file".into());
    }
    let plugins =
        std::path::absolute(plugins).map_err(|error| format!("resolve staged plugins: {error}"))?;
    let (started, child) = mpsc::sync_channel(0);
    let (finished, relay) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        match spawn_adapter(&claude, plugins, replace_subagents, code_mode) {
            Ok((process, input, session)) => {
                if started.send(Ok(process)).is_ok() {
                    let _ = finished.send(session.relay(input));
                }
            }
            Err(error) => {
                let _ = started.send(Err(error));
            }
        }
    });
    let mut child = child
        .recv()
        .map_err(|_| "Claude adapter launch ended before spawning")??;
    let error = loop {
        match relay.recv_timeout(Duration::from_millis(25)) {
            Ok(Ok(())) => return adapter_status(child.wait()),
            Ok(Err(error)) => break error,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break "Claude ACP relay ended unexpectedly".into();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(status) = child
                    .try_wait()
                    .map_err(|error| format!("wait for Claude adapter: {error}"))?
                {
                    return adapter_status(Ok(status));
                }
            }
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(error)
}

fn adapter_status(status: io::Result<ExitStatus>) -> Result<(), String> {
    let status = status.map_err(|error| format!("wait for Claude adapter: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Claude adapter exited with {status}"))
    }
}

fn spawn_adapter(
    claude: &Path,
    plugins: PathBuf,
    replace: bool,
    code_mode: bool,
) -> Result<(Child, ChildStdin, Session), String> {
    let (mut command, cache_lock, session) = prepare_adapter(claude, plugins, replace, code_mode)?;
    let mut child = command
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| format!("start Claude ACP adapter with Node: {error}"))?;
    drop(cache_lock);
    let stdin = child
        .stdin
        .take()
        .expect("Claude adapter was started with piped stdin");
    Ok((child, stdin, session))
}

fn prepare_adapter(
    claude: &Path,
    plugins: PathBuf,
    replace: bool,
    code_mode: bool,
) -> Result<(Command, fs::File, Session), String> {
    let library = libraries::load_pinned("harness_claude")?;
    if library.info.abi_minor < 3 || library.info.caps & CAP_BOOTSTRAP == 0 {
        return Err(
            "Claude ACP dispatch requires a verified ABI 1.3 library with bootstrap support".into(),
        );
    }
    let mut handle = library.allocate()?;
    let bootstrap = invoke(&mut handle, OP_BOOTSTRAP, &[replace.to_string().as_bytes()])?;
    let fields = bootstrap.split('\0').collect::<Vec<_>>();
    let [pin, "true", "true", "true", "CLAUDE_CODE_EXECUTABLE=", workflows @ ..] =
        fields.as_slice()
    else {
        return Err("invalid Claude ACP bootstrap recipe".into());
    };
    let expected_workflows: &[&str] = if replace {
        &["CLAUDE_CODE_DISABLE_WORKFLOWS=1"]
    } else {
        &[]
    };
    if workflows != expected_workflows {
        return Err("invalid Claude ACP workflow setting".into());
    }
    let home = libraries::agentpack_home().ok_or("cannot locate Agentpack adapter cache")?;
    let (adapter, cache_lock) = cache::verified_adapter(&home, pin)?;
    let mut command = Command::new("node");
    command.arg(adapter).env("CLAUDE_CODE_EXECUTABLE", claude);
    if !workflows.is_empty() {
        command.env("CLAUDE_CODE_DISABLE_WORKFLOWS", "1");
    }
    Ok((
        command,
        cache_lock,
        Session {
            handle,
            plugins,
            replace,
            code_mode,
        },
    ))
}

struct Session {
    handle: Handle,
    plugins: PathBuf,
    replace: bool,
    code_mode: bool,
}

impl Session {
    fn relay(mut self, mut child: ChildStdin) -> Result<(), String> {
        let mut input = io::stdin().lock();
        let mut line = Vec::new();
        loop {
            line.clear();
            let size = (&mut input)
                .take(MAX_FRAME + 1)
                .read_until(b'\n', &mut line)
                .map_err(|error| format!("read Claude ACP input: {error}"))?;
            if size == 0 {
                return Ok(());
            }
            if size as u64 > MAX_FRAME {
                return Err("Claude ACP frame exceeds the size limit".into());
            }
            if let Some(frame) = self.rewrite(&line)? {
                line = frame;
                line.push(b'\n');
            }
            match child.write_all(&line) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                Err(error) => return Err(format!("write Claude ACP input: {error}")),
            }
        }
    }

    fn rewrite(&mut self, line: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let Ok(mut frame) = serde_json::from_slice::<Value>(line) else {
            return Ok(None);
        };
        let Some(method) = frame.get("method").and_then(Value::as_str) else {
            return Ok(None);
        };
        match invoke(&mut self.handle, OP_SESSION_METHOD, &[method.as_bytes()])?.as_str() {
            "configure" => {}
            "unchanged" => return Ok(None),
            _ => return Err("invalid Claude ACP method recipe".into()),
        }
        let frame = frame.as_object_mut().unwrap();
        let params = frame.entry("params").or_insert_with(|| json!({}));
        let Some(params) = params.as_object_mut() else {
            return Ok(None);
        };
        let staged = read_staged(&self.plugins, self.code_mode)
            .map_err(|error| format!("read staged Claude settings: {error}"))?;
        let tool_plan = invoke(
            &mut self.handle,
            OP_SESSION_TOOLS,
            &[
                self.replace.to_string().as_bytes(),
                self.code_mode.to_string().as_bytes(),
            ],
        )?;
        let tools = tool_plan.split('\0').collect::<Vec<_>>();
        let ["tools", tools @ ..] = tools.as_slice() else {
            return Err("invalid Claude ACP tools recipe".into());
        };
        if staged.plugins.is_empty()
            && staged.settings.is_none()
            && tools.is_empty()
            && staged.servers.is_empty()
        {
            return Ok(None);
        }
        let meta = object(params.entry("_meta").or_insert(Value::Null));
        let claude = object(meta.entry("claudeCode").or_insert(Value::Null));
        let options = object(claude.entry("options").or_insert(Value::Null));
        let existing = options
            .get("plugins")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let plugins = merge_plugins(&mut self.handle, existing, staged.plugins)?;
        if !plugins.is_empty() {
            options.insert("plugins".into(), Value::Array(plugins));
        }
        if let Some(path) = staged.settings {
            options.insert("settings".into(), Value::from(path));
        }
        if !tools.is_empty() || !staged.servers.is_empty() {
            let mut denied = match options.remove("disallowedTools") {
                Some(Value::Array(entries)) => entries,
                _ => Vec::new(),
            };
            denied.extend(tools.iter().copied().map(Value::from));
            denied.extend(staged.servers.into_iter().map(Value::from));
            options.insert("disallowedTools".into(), Value::Array(denied));
        }
        serde_json::to_vec(frame)
            .map(Some)
            .map_err(|error| format!("encode Claude ACP frame: {error}"))
    }
}

fn object(value: &mut Value) -> &mut Map<String, Value> {
    if !value.is_object() {
        *value = json!({});
    }
    value.as_object_mut().unwrap()
}

fn merge_plugins(
    handle: &mut Handle,
    existing: &[Value],
    staged: Vec<String>,
) -> Result<Vec<Value>, String> {
    let input = existing
        .iter()
        .map(|plugin| {
            plugin
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .as_bytes()
        })
        .chain(staged.iter().map(|path| path.as_bytes()));
    let count = existing.len().to_string();
    let input = std::iter::once(count.as_bytes())
        .chain(input)
        .collect::<Vec<_>>();
    let plan = invoke(handle, OP_SESSION_PLUGINS, &input)?;
    let mut fields = plan.split('\0');
    if fields.next() != Some("plan") || fields.next() != Some("plugins") {
        return Err("invalid Claude ACP plugins recipe".into());
    }
    let mut previous = None;
    fields
        .map(|field| {
            let index = field
                .parse::<usize>()
                .ok()
                .filter(|index| {
                    *index < input.len() - 1 && previous.is_none_or(|before| *index > before)
                })
                .ok_or("invalid Claude ACP plugin index")?;
            previous = Some(index);
            Ok(if let Some(plugin) = existing.get(index) {
                plugin.clone()
            } else {
                json!({"type": "local", "path": staged[index - existing.len()]})
            })
        })
        .collect()
}

struct Staged {
    plugins: Vec<String>,
    settings: Option<String>,
    servers: Vec<String>,
}

fn read_staged(root: &Path, code_mode: bool) -> io::Result<Staged> {
    let mut plugins = Vec::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    for entry in entries.into_iter().flatten() {
        let path = entry?.path();
        if path.join(".claude-plugin/plugin.json").exists() {
            plugins.push(path_text(&path)?);
        }
    }
    plugins.sort();
    let bundle = root.join("agentpack-bundle");
    let settings = bundle.join("agentpack-settings.json");
    let settings = match settings.symlink_metadata() {
        Ok(info) if info.is_file() => Some(path_text(&settings)?),
        Ok(_) => {
            return Err(io::Error::other(
                "staged Claude settings are not a regular file",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut servers = Vec::new();
    if code_mode {
        match cache::small_file(&bundle.join("mcp-code-servers.json"), 1 << 20) {
            Ok(data) => {
                let by_harness: Option<Map<String, Value>> = serde_json::from_slice(&data)?;
                if let Some(claude) = by_harness
                    .as_ref()
                    .and_then(|harnesses| harnesses.get("claude"))
                    .filter(|value| !value.is_null())
                {
                    let entries = claude
                        .as_object()
                        .ok_or_else(|| io::Error::other("invalid staged code mode MCP servers"))?;
                    servers.extend(entries.keys().map(|name| {
                        let sanitized: String = name
                            .chars()
                            .map(|ch| {
                                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                                    ch
                                } else {
                                    '_'
                                }
                            })
                            .collect();
                        format!("mcp__plugin_agentpack-bundle_{sanitized}")
                    }));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Staged {
        plugins,
        settings,
        servers,
    })
}

fn path_text(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("Claude staged paths must use Unicode"))
}

fn invoke(handle: &mut Handle, op: u32, input: &[&[u8]]) -> Result<String, String> {
    let (status, [data]) = handle.invoke(op, input, 1 << 20)?;
    if status != ERR_OK {
        return Err(format!(
            "Claude ACP operation {op} returned status {status}"
        ));
    }
    String::from_utf8(data).map_err(|_| format!("Claude ACP operation {op} returned invalid text"))
}

mod dispatch;
mod spec;

pub use dispatch::{ManagedDecision, ManagedHooks};

use serde_json::{json, Map, Value};
use spec::Spec;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs, io,
    io::{Read, Write},
    path::Path,
    process::{Command, ExitCode, Stdio},
};

pub fn run(args: &[OsString]) -> ExitCode {
    match execute(args) {
        Ok(status) => ExitCode::from(status),
        Err((code, message)) => {
            let _ = writeln!(std::io::stderr().lock(), "{message}");
            if code == 1 {
                record_failure();
            }
            ExitCode::from(code)
        }
    }
}

fn execute(args: &[OsString]) -> Result<u8, (u8, String)> {
    let (flags, args, then) = parse(args)?;
    let Some((kind, extra)) = args.split_first() else {
        return Err(usage("hook-exec requires a kind"));
    };
    let required = |key| {
        flags
            .get(key)
            .copied()
            .ok_or_else(|| usage(format!("hook-exec requires --{key}")))
    };
    let target = required("target")?;
    if !matches!(
        target,
        "agy" | "claude" | "codex" | "cursor" | "grok" | "omp" | "opencode"
    ) {
        return Err(usage(format!("unknown harness target {target:?}")));
    }
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input).map_err(failure)?;
    let mut status = 0;
    let value = match *kind {
        "dispatch" => {
            let event = required("event")?;
            let directory = Path::new(required("specs-dir")?);
            no_args(extra)?;
            let event = parse_event(event)?;
            has_renderer(target)?;
            match dispatch::run(directory, event, &input, None) {
                Some(result) => {
                    if result.decision == "deny" && target != "agy" {
                        status = 2;
                    }
                    dispatch::render(target, event, result)
                }
                None if target == "agy" => dispatch::render(target, event, Default::default()),
                None => json!({}),
            }
        }
        "code-mode" if target == "cursor" => {
            if env::var_os("AGENTPACK_CODE_MODE").is_some_and(|value| !value.is_empty()) {
                json!({"permission":"deny", "user_message":"Code mode: do this inside an agentpack execute script (sh, write, edit, apply_patch, MCP tools)."})
            } else {
                json!({})
            }
        }
        "inject-guidance" => {
            let event = required("event")?;
            let file = required("file")?;
            no_args(extra)?;
            let body = fs::read(file).map_err(failure)?;
            let event = parse_event(event)?;
            json!({"hookSpecificOutput":{"hookEventName":event,"additionalContext":String::from_utf8_lossy(&body)}})
        }
        "session-state" => {
            let session = required("session")?;
            let state = required("state")?;
            let payload = if let Some(payload) = then.last() {
                no_args(extra)?;
                *payload
            } else if let ("codex", [payload]) = (target, extra) {
                *payload
            } else {
                no_args(extra)?;
                ""
            };
            session_state(session, state, payload, &input, &then);
            return Ok(0);
        }
        kind => {
            let path = Path::new(required("spec")?);
            no_args(extra)?;
            let spec = Spec::load(path).map_err(failure)?;
            if kind == "command" {
                let output = spec.command(&input, None).map_err(failure)?;
                io::stdout().write_all(&output.stdout).map_err(failure)?;
                io::stderr().write_all(&output.stderr).map_err(failure)?;
                return Ok(spec::exit_code(&output));
            }
            if !matches!(kind, "http" | "prompt" | "agent") {
                return Err(usage(format!("unknown hook-exec kind {kind:?}")));
            }
            if kind != spec.handler.kind() {
                return Err(failure(format!("{kind} executor received non-{kind} hook")));
            }
            let result = spec.result(&input, None).map_err(failure)?;
            has_renderer(target)?;
            dispatch::render(target, &spec.event, result)
        }
    };
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value).map_err(failure)?;
    stdout.write_all(b"\n").map_err(failure)?;
    Ok(status)
}

const FLAGS: &[&str] = &[
    "event",
    "file",
    "session",
    "spec",
    "specs-dir",
    "state",
    "target",
];
type Args<'a> = (BTreeMap<&'a str, &'a str>, Vec<&'a str>, Vec<&'a str>);

fn parse(args: &[OsString]) -> Result<Args<'_>, (u8, String)> {
    let mut all = args
        .iter()
        .map(|arg| arg.to_str().ok_or_else(|| usage("invalid hook argument")));
    let mut flags = BTreeMap::new();
    let mut args = Vec::new();
    while let Some(arg) = all.next() {
        let arg = arg?;
        if arg == "--" {
            return Ok((flags, args, all.collect::<Result<_, _>>()?));
        }
        if let Some(flag) = arg.strip_prefix("--") {
            let (key, inline) = flag
                .split_once('=')
                .map_or((flag, None), |(key, value)| (key, Some(value)));
            if !FLAGS.contains(&key) {
                return Err(usage(format!("unknown flag: --{key}")));
            }
            let value = match inline {
                Some(value) => value,
                None => all
                    .next()
                    .ok_or_else(|| usage(format!("flag needs an argument: --{key}")))??,
            };
            flags.insert(key, value);
        } else {
            args.push(arg);
        }
    }
    Ok((flags, args, Vec::new()))
}

fn has_renderer(target: &str) -> Result<(), (u8, String)> {
    if target == "grok" {
        Err(usage("grok has no agentpack hooks"))
    } else {
        Ok(())
    }
}

pub(crate) fn payload_timeout(handler: &Map<String, Value>) -> Option<u64> {
    handler
        .get("type")
        .and_then(Value::as_str)
        .filter(|kind| *kind == "command")?;
    let timeout = handler.get("timeout")?;
    timeout.as_u64().or_else(|| {
        let seconds = timeout.as_f64()?;
        (seconds >= 0.0 && seconds < u64::MAX as f64 && seconds.fract() == 0.0)
            .then_some(seconds as u64)
    })
}

pub(crate) fn execution_handler(handler: &Map<String, Value>) -> Option<Value> {
    let text = |name| handler.get(name).and_then(Value::as_str);
    let (tag, mut fields, keys): (_, _, &[_]) = match text("type")? {
        "command" => ("Command", json!({"command":text("command")?}), &[]),
        "http" => ("Http", json!({"url":text("url")?}), &["method"]),
        "prompt" => ("Prompt", json!({"prompt":text("prompt")?}), &["model"]),
        "agent" => (
            "Agent",
            json!({"prompt":text("prompt").or_else(|| text("instruction"))?}),
            &["agent", "model"],
        ),
        _ => return None,
    };
    for &key in keys {
        if let Some(value) = text(key).filter(|value| !value.is_empty()) {
            fields[key] = value.into();
        }
    }
    if tag == "Command" {
        if let Some(args) = handler
            .get("args")
            .and_then(Value::as_array)
            .filter(|args| !args.is_empty())
        {
            if !args.iter().all(Value::is_string) {
                return None;
            }
            fields["args"] = args.clone().into();
        }
        if let Some(timeout) = payload_timeout(handler) {
            fields["timeout_secs"] = timeout.into();
        }
    } else if tag == "Http" {
        if let Some(body) = handler.get("body").filter(|value| !value.is_null()) {
            fields["body"] = body.clone();
        }
        if let Some(headers) = handler.get("headers").and_then(Value::as_object) {
            let headers = Map::from_iter(
                headers
                    .iter()
                    .filter(|(_, value)| value.is_string())
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
            if !headers.is_empty() {
                fields["headers"] = headers.into();
            }
        }
    }
    Some(Value::Object(Map::from_iter([(tag.to_owned(), fields)])))
}

pub(super) fn parse_event(event: &str) -> Result<&str, (u8, String)> {
    dispatch::event_name(event).ok_or_else(|| usage(format!("unknown hook event {event:?}")))
}

fn no_args(args: &[&str]) -> Result<(), (u8, String)> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(usage(format!("unexpected arguments: {}", args.join(" "))))
    }
}

fn usage(message: impl Into<String>) -> (u8, String) {
    (2, message.into())
}
fn failure(error: impl std::fmt::Display) -> (u8, String) {
    (1, error.to_string())
}

fn record_failure() {
    crate::state::obs::command_failure(&["hook-exec".into()]);
}

fn session_state(session: &str, state: &str, payload: &str, input: &[u8], then: &[&str]) {
    let notice = serde_json::from_str::<Value>(payload);
    let report = notice
        .as_ref()
        .map_or(true, |notice| notice["type"] == "agent-turn-complete");
    if report {
        let input: Value = serde_json::from_slice(input).unwrap_or_default();
        let agent_session = input["session_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .or_else(|| {
                notice
                    .as_ref()
                    .ok()
                    .and_then(|notice| notice["thread-id"].as_str())
            });
        if report_state(session, state, agent_session).is_err() {
            record_failure();
        }
    }
    if let Some((command, args)) = then.split_first() {
        if Command::new(command)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_err()
        {
            record_failure();
        }
    }
}

fn report_state(id: &str, state: &str, agent_session: Option<&str>) -> Result<(), String> {
    if !id.starts_with("session-")
        || id.contains(['/', '\\'])
        || Path::new(id).file_name() != Some(id.as_ref())
    {
        return Err("invalid session ID".into());
    }
    let home = crate::libraries::agentpack_home().ok_or("cannot find the Agentpack home")?;
    let file = fs::File::open(home.join("network/sessions").join(id).join("worker.json"))
        .map_err(|error| error.to_string())?;
    #[derive(serde::Deserialize)]
    struct Record {
        id: String,
        address: std::net::SocketAddrV4,
        secret: String,
    }
    let record: Record =
        serde_json::from_reader(file.take(1 << 20)).map_err(|error| error.to_string())?;
    if record.id != id
        || *record.address.ip() != std::net::Ipv4Addr::LOCALHOST
        || record.address.port() == 0
        || record.secret.len() != 64
    {
        return Err("invalid worker record".into());
    }
    let mut body = json!({"state":state});
    if let Some(id) = agent_session.filter(|id| !id.is_empty()) {
        body["agent_session_id"] = json!(id);
    }
    let client: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(3)))
        .build()
        .into();
    let reply = client
        .post(format!("http://{}/agent-state", record.address))
        .header("authorization", format!("Bearer {}", record.secret))
        .send(body.to_string())
        .map_err(|error| error.to_string())?;
    if reply.status() != 204 {
        return Err("worker refused agent state".into());
    }
    Ok(())
}

pub fn code_command(
    specs: &Path,
    target: &str,
    event: &str,
    cwd: &Path,
    session: &str,
    (tool, tool_input): (&str, Value),
    response: Option<&Value>,
) -> Result<(), String> {
    if target == "grok" {
        return Ok(());
    }
    let mut input = json!({"hook_event_name":event,"session_id":session,"cwd":cwd,"tool_name":tool,"tool_input":tool_input});
    if let Some(response) = response {
        input["tool_response"] = response.clone();
    }
    if let Some(result) = dispatch::run(specs, event, input.to_string().as_bytes(), Some(cwd))
        .filter(|result| result.decision == "deny")
    {
        return Err(if result.message.is_empty() {
            "blocked by a hook".into()
        } else {
            result.message
        });
    }
    Ok(())
}

use super::*;

const UNAVAILABLE: &str = "the chat's worker is unavailable. Restart the chat and try again";
const OLD: &str = "the chat needs a restart to run sh";
const LIMIT: usize = 64 << 10;

fn post(ctx: &Ctx, path: &str, body: Value, timeout: Duration) -> Result<Value, String> {
    let chat = ctx.actor.chat.clone();
    let record = ctx
        .gateway(move |g| worker_conversation::WorkerRecord::load(g.archive.home, &chat))?
        .map_err(|_| UNAVAILABLE)?;
    let mut res = lifecycle::local_client(timeout)
        .post(format!("http://{}{path}", record.address))
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {}", record.secret))
        .header("traceparent", ctx.sender.traceparent())
        .send(body.to_string().as_bytes())
        .map_err(|_| UNAVAILABLE)?;
    let status = res.status();
    if status.as_u16() == 404 {
        return Err(OLD.into());
    }
    let bytes = res
        .body_mut()
        .with_config()
        .limit(if status.is_success() {
            4 << 20
        } else {
            4 << 10
        })
        .read_to_vec()
        .map_err(|_| "the chat's worker stopped responding. The request may have gone through")?;
    if !status.is_success() {
        let reason = String::from_utf8_lossy(&bytes);
        let text = reason.trim();
        return Err(if text.is_empty() {
            format!("the chat's worker returned {status}")
        } else {
            text.into()
        });
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid worker response".into())
}

fn row(
    ctx: &Ctx,
    path: &str,
    body: Value,
    timeout: u64,
    name: &'static str,
) -> Result<Value, String> {
    let logs = ctx.gateway(|g| g.logs.hook.logs())?;
    let mut event = crate::state::obs::Event::new(
        &logs.node,
        "gateway",
        "gateway.code_cell",
        name,
        &ctx.sender.traceparent(),
    );
    event.session_id = ctx.actor.chat.clone();
    let result = post(ctx, path, body, Duration::from_secs(timeout));
    if result.is_err() {
        event.fail("code cell transcript update failed");
    }
    logs.record(event);
    result
}

pub(super) fn script_start(ctx: &Ctx, id: &str, code: &str) -> String {
    if row(
        ctx,
        "/exec/script",
        json!({"cell_id":id,"code":code}),
        1,
        "script_row",
    )
    .is_err_and(|e| e == OLD)
    {
        return id.to_owned();
    }
    format!("script-cell-{id}")
}

pub(super) fn script_end(ctx: &Ctx, id: &str, result: Value, images: Vec<Value>) {
    let _ = row(
        ctx,
        "/exec/script",
        json!({"cell_id":id,"result":result,"images":images}),
        1,
        "script_row",
    );
}

pub(super) fn nested(
    ctx: &Ctx,
    id: &str,
    name: &str,
    input: Value,
    call: impl FnOnce() -> Result<Value, String>,
) -> Result<Value, String> {
    // App tool fields may carry environment values, so the transcript only records the tool name.
    let hide = APP_TOOLS.contains(&name);
    let started = row(
        ctx,
        "/exec/start",
        json!({"cell":id,"title":name,"input":if hide { Value::Null } else { input }}),
        1,
        "start_row",
    );
    let result = call();
    if let Some(call) = started
        .ok()
        .and_then(|v| v["call"].as_str().map(str::to_owned))
    {
        let clip = |s: &str| s[s.ceil_char_boundary(s.len().saturating_sub(LIMIT))..].to_owned();
        let (output, error) = match &result {
            Ok(value) if !hide => (clip(&value.to_string()), String::new()),
            Err(error) => (
                String::new(),
                if hide {
                    "App tool failed".into()
                } else {
                    clip(error)
                },
            ),
            _ => (String::new(), String::new()),
        };
        let _ = row(
            ctx,
            "/exec/done",
            json!({"cell":id,"call":call,"result":{"output":output},"error":error}),
            5,
            "finish_row",
        );
    }
    result
}

// The socket belongs to the cell. Closing it on cancellation also cancels a Go worker's request.
fn shell_request(ctx: &Ctx, cell: &Cell, body: Value) -> Result<Value, String> {
    use std::io::Write;
    use std::net::{Shutdown, TcpStream};

    let chat = ctx.actor.chat.clone();
    let (record, local) = ctx.gateway(move |g| {
        (
            worker_conversation::WorkerRecord::load(g.archive.home, &chat),
            mesh::node_id(g.db),
        )
    })?;
    let record = record.map_err(|_| UNAVAILABLE)?;
    let node = body["node"].as_str().unwrap_or_default();
    if !(node.is_empty() || local.as_deref() == Ok(node)) {
        let enabled = ctx.gateway(|g| {
            integer_query(g.db, b"SELECT coalesce((SELECT value FROM agent_defaults WHERE key='remote_commands'), 1)", &[]).ok().flatten().unwrap_or_default() != 0
        })?;
        return Err(if enabled {
            "Remote code-mode commands are unavailable"
        } else {
            "Commands on other machines are off"
        }
        .into());
    }
    let mut socket = TcpStream::connect_timeout(&record.address, Duration::from_secs(2))
        .map_err(|_| UNAVAILABLE)?;
    let io_error = |_| "the chat's worker stopped responding. The request may have gone through";
    let data = body.to_string();
    socket
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(io_error)?;
    write!(socket, "POST /exec HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\ntraceparent: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}", record.address, record.secret, ctx.sender.traceparent(), data.len(), data).map_err(io_error)?;
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(io_error)?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        if cell.stop.cancelled() {
            let _ = socket.shutdown(Shutdown::Both);
            return Err("context canceled".into());
        }
        match socket.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) if n + bytes.len() <= RESPONSE_LIMIT => bytes.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            other => {
                let _ = socket.shutdown(Shutdown::Both);
                return Err(match other {
                    Ok(_) => "worker response exceeds byte limit".into(),
                    Err(e) => io_error(e).into(),
                });
            }
        }
    }
    let (status, data, _) =
        parse(&bytes).ok_or_else(|| io_error(std::io::Error::other("invalid response")))?;
    if status == 404 {
        return Err(OLD.into());
    }
    if status != 200 {
        let text = String::from_utf8_lossy(&data[..data.len().min(4096)])
            .trim()
            .to_owned();
        return Err(if text.is_empty() {
            format!("the chat's worker returned {status}")
        } else {
            text
        });
    }
    serde_json::from_slice(&data).map_err(|_| "invalid worker response".into())
}

pub(super) fn call(
    ctx: &Ctx,
    cell: &Cell,
    log_id: &str,
    name: &str,
    input: Value,
) -> Result<Value, String> {
    if name == "sh" {
        let mut input = if let Some(command) = input.as_str() {
            json!({"cmd":command})
        } else {
            input
        };
        let keys = [
            "cmd",
            "command",
            "cwd",
            "node",
            "timeout_ms",
            "require_complete_output",
        ];
        argument_keys(&input, &keys)?;
        let command = string_preferred(&input, "cmd", "command");
        if command.trim().is_empty() {
            return Err("sh needs a command: tools.sh(\"go test ./...\") or tools.sh({cmd: \"go test ./...\"})".into());
        }
        input["cmd"] = command.into();
        let complete = input["require_complete_output"] == true;
        let input = json!({"cmd":input["cmd"],"cwd":input["cwd"],"node":input["node"],"timeout_ms":input["timeout_ms"],"cell":log_id});
        let raw = shell_request(ctx, cell, input)?;
        let field = |key: &str| raw[key].as_str().unwrap_or_default();
        let (mut stdout, stderr) = (field("stdout"), field("stderr"));
        if stdout.is_empty() && stderr.is_empty() {
            stdout = field("output");
        }
        let truncated = raw["truncated"] == true;
        const WARNING: &str =
            "shell output is incomplete (capture limit: 1048576 bytes); read large files in chunks";
        if truncated && complete {
            return Err(WARNING.into());
        }
        static ANSI: LazyLock<regex::Regex> =
            LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap());
        let mut out = json!({"exit_code":raw["exit_code"].as_i64().unwrap_or_default(), "stdout":ANSI.replace_all(stdout,""),"stderr":ANSI.replace_all(stderr,""),"truncated":truncated});
        if truncated {
            out["warning"] = WARNING.into();
        }
        return Ok(out);
    }
    let op = if name == "apply_patch" { "patch" } else { name };
    let mut file = if let Some(path) = input.as_str() {
        json!({(if op == "patch" { "patch" } else { "path" }):path})
    } else {
        input
    };
    let keys = [
        "path",
        "file_path",
        "old",
        "old_string",
        "new",
        "new_string",
        "replace_all",
        "offset",
        "limit",
        "patch",
        "input",
        "cwd",
        "node",
        "content",
    ];
    argument_keys(&file, &keys)?;
    for (key, alias) in [
        ("path", "file_path"),
        ("old", "old_string"),
        ("new", "new_string"),
        ("patch", "input"),
    ] {
        file[key] = string_preferred(&file, key, alias).into();
        file.as_object_mut().unwrap().remove(alias);
    }
    if file["patch"].as_str().unwrap_or_default().len() > 128 << 10 {
        return Err("apply_patch input exceeds 128 KiB; split the patch into smaller chunks or work with files on disk".into());
    }
    let (cwd, node) = (
        file.as_object_mut().unwrap().remove("cwd"),
        file.as_object_mut().unwrap().remove("node"),
    );
    file["op"] = op.into();
    let path = file["path"].as_str().unwrap_or_default();
    let title = if name == "apply_patch" || path.is_empty() {
        name.into()
    } else {
        format!("{name} {path}")
    };
    let result = shell_request(
        ctx,
        cell,
        json!({"cmd":title,"cwd":cwd,"node":node,"file":file,"cell":log_id}),
    )?;
    Ok(result["stdout"].as_str().unwrap_or_default().into())
}

fn argument_keys(input: &Value, keys: &[&str]) -> Result<(), String> {
    for key in input.as_object().ok_or("expected an object")?.keys() {
        if !keys.contains(&key.as_str()) {
            return Err(format!("json: unknown field {key:?}"));
        }
    }
    Ok(())
}

fn string_preferred<'a>(input: &'a Value, key: &str, alias: &str) -> &'a str {
    input[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| input[alias].as_str())
        .unwrap_or_default()
}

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
    let hide = APP_TOOLS.contains(&name) || name.starts_with("mcp__");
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
                    "Tool failed".into()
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

fn shell_request(ctx: &Ctx, cell: &Cell, body: Value) -> Result<Value, String> {
    let chat = ctx.actor.chat.clone();
    let (record, local) = ctx.gateway(move |g| {
        (
            worker_conversation::WorkerRecord::load(g.archive.home, &chat),
            mesh::node_id(g.db),
        )
    })?;
    let record = record.map_err(|_| UNAVAILABLE)?;
    let local = local.map_err(|e| e.1)?;
    let node = body["node"].as_str().unwrap_or_default();
    let auth = format!("Bearer {}", record.secret);
    if node.is_empty() || node == local {
        return exec_result(
            send(
                ctx,
                cell,
                record.address,
                "/exec",
                &[("Authorization", &auth)],
                &body,
                Duration::from_secs(31 * 60),
            )
            .map_err(|e| e.1)?,
            OLD,
        );
    }
    let chat = ctx.actor.chat.clone();
    let (row, enabled) = ctx.gateway(move |g| {
        (saved_sessions::lookup(g.db, &chat, false, ""), integer_query(g.db, b"SELECT coalesce((SELECT value FROM agent_defaults WHERE key='remote_commands'), 1)", &[]))
    })?;
    if enabled.map_err(|_| "agent defaults unavailable")? != Some(1) {
        return Err("Commands on other machines are off".into());
    }
    let row = row.map_err(|e| e.1)?.ok_or(UNAVAILABLE)?;
    let project = std::path::Path::new(&row.directory)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut ask = body.clone();
    ask["machine"] = node.into();
    ask["project"] = project.into();
    let permit = exec_result(
        send(
            ctx,
            cell,
            record.address,
            "/exec/ask",
            &[("Authorization", &auth)],
            &ask,
            Duration::from_secs(31 * 60),
        )
        .map_err(|e| e.1)?,
        OLD,
    )?;
    let result = remote(ctx, cell, node, project, &row, &body);
    let log = match &result {
        Ok(value) => {
            json!({"exit_code":value["exit_code"],"output":log_tail(value["output"].as_str().unwrap_or_default()),"truncated":value["truncated"]})
        }
        Err(_) => json!({}),
    };
    let error = result
        .as_ref()
        .err()
        .map(|message| log_tail(message))
        .unwrap_or_default();
    let _ = self::row(
        ctx,
        "/exec/done",
        json!({"call":permit["call"],"cell":body["cell"],"result":log,"error":error}),
        5,
        "finish_row",
    );
    result
}

fn log_tail(value: &str) -> &str {
    &value[value.ceil_char_boundary(value.len().saturating_sub(LIMIT))..]
}

fn remote(
    ctx: &Ctx,
    cell: &Cell,
    node: &str,
    project: &str,
    row: &saved_sessions::SessionRow,
    body: &Value,
) -> Result<Value, String> {
    let id = node.to_owned();
    let address = ctx.gateway(move |g| mesh::target(g, &id))?.map_err(|e| {
        if e.0 == 503 {
            format!("{node} is offline")
        } else {
            e.1.into()
        }
    })?;
    let body = json!({"cmd":body["cmd"],"cwd":body["cwd"],"timeout_ms":body["timeout_ms"],"project":project,"file":body["file"]});
    // The other machine gives the command this chat's Vault secrets, as this machine's worker does.
    let session = row.id.clone();
    let grants = ctx
        .gateway(move |g| crate::gateway::credentials::mcp::chat_secrets(g.db, &session))?
        .map_err(|e| e.1.to_owned())?;
    let grants = serde_json::to_string(&grants).map_err(|e| e.to_string())?;
    let headers = [
        ("X-Agentpack-User", ctx.actor.email.as_str()),
        ("X-Agentpack-Incarnation", ctx.actor.incarnation.as_str()),
        ("X-Agentpack-Exec-Harness", row.harness.as_str()),
        ("X-Agentpack-Exec-Mode", row.mode.as_str()),
        ("X-Agentpack-Exec-Session", row.id.as_str()),
        ("X-Agentpack-Exec-Secrets", grants.as_str()),
    ];
    let response = send(
        ctx,
        cell,
        address,
        "/api/exec",
        &headers,
        &body,
        Duration::from_secs(5 * 60),
    )
    .map_err(|(connect, message)| {
        if connect {
            format!("{node} is offline")
        } else {
            message
        }
    })?;
    if response.0 == 503 {
        return Err(format!("{node} is offline"));
    }
    exec_result(response, &format!("{node} needs update"))
}

fn exec_result((status, body): (u16, Vec<u8>), missing: &str) -> Result<Value, String> {
    if status == 404 {
        return Err(missing.into());
    }
    if status != 200 {
        let reason = String::from_utf8_lossy(&body[..body.len().min(4096)]);
        let text = reason.trim();
        return Err(if text.is_empty() {
            status_text(status)
        } else {
            text.to_owned()
        });
    }
    serde_json::from_slice(&body).map_err(|_| "invalid worker response".into())
}

// The socket belongs to the cell. Closing it cancels the command on either a Go or Rust server.
fn send(
    ctx: &Ctx,
    cell: &Cell,
    address: std::net::SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: &Value,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), (bool, String)> {
    use std::io::Write;
    use std::net::{Shutdown, TcpStream};
    let io_error = |_| {
        (
            false,
            "the chat's worker stopped responding. The request may have gone through".to_owned(),
        )
    };
    let mut socket = TcpStream::connect_timeout(&address, Duration::from_secs(2))
        .map_err(|_| (true, UNAVAILABLE.into()))?;
    let data = body.to_string();
    socket
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(io_error)?;
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\ntraceparent: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        ctx.sender.traceparent(),
        data.len()
    );
    for (name, value) in headers {
        if ureq::http::HeaderValue::from_str(value).is_err() {
            return Err((false, "invalid command request header".into()));
        }
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    write!(socket, "{request}\r\n{data}").map_err(io_error)?;
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(io_error)?;
    let end = std::time::Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        if cell.stop.cancelled() || std::time::Instant::now() >= end {
            let _ = socket.shutdown(Shutdown::Both);
            return Err((false, "context canceled".into()));
        }
        match socket.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) if n + bytes.len() <= RESPONSE_LIMIT + (64 << 10) => {
                bytes.extend_from_slice(&chunk[..n])
            }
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
            Ok(_) => return Err((false, "worker response exceeds byte limit".into())),
            Err(e) => return Err(io_error(e)),
        }
    }
    let (status, data, _) =
        parse(&bytes).ok_or_else(|| io_error(std::io::Error::other("invalid response")))?;
    Ok((status, data))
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

use super::*;
use std::io::Write as _;

// The stateless streamable HTTP transport with JSON responses.
pub(super) fn transport(
    sender: &Link,
    request: &mut Request,
    actor: &Actor,
    flavour: &str,
) -> Exchange {
    let version = unique_header(request, "Mcp-Protocol-Version")
        .ok()
        .flatten()
        .unwrap_or("")
        .to_owned();
    if !version.is_empty()
        && !SUPPORTED.split(',').any(|v| v == version)
        && version.as_str() < "2026-07-28"
    {
        return rejected(
            400,
            &format!("Bad Request: Unsupported protocol version (supported versions: {SUPPORTED})"),
        );
    }
    if *request.method() != Method::Post {
        return Exchange::Buffered(add(text(405, "Method Not Allowed"), "Allow", "POST"));
    }
    if request
        .body_length()
        .is_some_and(|n| n as u64 > MESSAGE_LIMIT)
    {
        return rejected(
            413,
            "request exceeds 12 MiB; message images can total at most 8 MiB before base64 encoding",
        );
    }
    let media = unique_header(request, "Content-Type")
        .ok()
        .flatten()
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media != "application/json" {
        return rejected(415, "Content-Type must be 'application/json'");
    }
    let accept: Vec<String> = request
        .headers()
        .iter()
        .filter(|h| h.field.equiv("Accept"))
        .flat_map(|h| {
            h.value
                .as_str()
                .split(',')
                .map(|s| {
                    s.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase()
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let any = accept.iter().any(|a| a == "*/*");
    if !(any
        || accept
            .iter()
            .any(|a| a == "application/json" || a == "application/*"))
        || !(any
            || accept
                .iter()
                .any(|a| a == "text/event-stream" || a == "text/*"))
    {
        return rejected(
            400,
            "Accept must contain both 'application/json' and 'text/event-stream'",
        );
    }
    if request
        .headers()
        .iter()
        .any(|h| h.field.equiv("Last-Event-ID"))
    {
        return rejected(400, "can't send Last-Event-ID for POST request");
    }
    let mut body = Vec::new();
    if request
        .as_reader()
        .take(MESSAGE_LIMIT + 1)
        .read_to_end(&mut body)
        .is_err()
    {
        return rejected(400, "failed to read body");
    }
    if body.len() as u64 > MESSAGE_LIMIT {
        return rejected(413, &format!("request body exceeds {MESSAGE_LIMIT} bytes"));
    }
    if body.is_empty() {
        return rejected(400, "POST requires a non-empty body");
    }
    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(err) if err.is_eof() => {
            return rejected(
                400,
                "malformed payload: unmarshaling jsonrpc message: unexpected end of JSON input",
            )
        }
        Err(err) => return rejected(400, &format!("malformed payload: {err}")),
    };
    let modern = version.as_str() >= SESSIONLESS;
    let (messages, batch) = match message {
        Value::Array(messages) => (messages, true),
        Value::Null => (Vec::new(), true),
        message => (vec![message], false),
    };
    if messages.is_empty() {
        return rejected(400, "malformed payload: empty batch");
    }
    for message in &messages {
        if let Err(message) = validate_frame(message) {
            return rejected(400, &format!("malformed payload: {message}"));
        }
    }
    if batch && version.as_str() >= "2025-06-18" {
        return rejected(400, &format!("JSON-RPC batching is not supported in 2025-06-18 and later (request version: {version})"));
    }
    // Validate the entire batch before executing a tool.
    let mut calls = Vec::new();
    for message in &messages {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue;
        };
        let id = &message["id"];
        let notification = match method {
            "notifications/cancelled"
            | "notifications/initialized"
            | "notifications/roots/list_changed"
            | "notifications/progress" => true,
            "initialize"
            | "server/discover"
            | "ping"
            | "logging/setLevel"
            | "resources/list"
            | "resources/templates/list"
            | "resources/read"
            | "resources/subscribe"
            | "resources/unsubscribe"
            | "prompts/list"
            | "prompts/get"
            | "completion/complete"
            | "tools/list"
            | "tools/call"
            | "agentpack/skills"
            | "subscriptions/listen" => false,
            _ => {
                let error = format!("JSON RPC not handled: {method:?} unsupported");
                return if modern && !id.is_null() {
                    rpc_reply(404, error_response(id, -32601, &error))
                } else {
                    rejected(400, &error)
                };
            }
        };
        if notification == !id.is_null() {
            let kind = if notification {
                "unexpected"
            } else {
                "missing"
            };
            return rejected(400, &format!("invalid request: {kind} id for {method:?}"));
        }
        if matches!(
            method,
            "initialize"
                | "logging/setLevel"
                | "resources/read"
                | "resources/subscribe"
                | "resources/unsubscribe"
                | "prompts/get"
                | "completion/complete"
                | "tools/call"
                | "subscriptions/listen"
                | "notifications/progress"
        ) && message.get("params").is_none()
        {
            return rejected(400, "invalid request: missing required \"params\"");
        }
        let params = &message["params"];
        let meta_version = params["_meta"][META_VERSION].as_str().unwrap_or_default();
        if (modern && !notification) || !meta_version.is_empty() {
            if version.is_empty() {
                return rpc_reply(400, error_response(id, -32020, &format!("Mcp-Protocol-Version header is required for requests carrying {META_VERSION:?}")));
            }
            if meta_version.is_empty() {
                return rpc_reply(
                    400,
                    error_response(
                        id,
                        -32602,
                        &format!("missing or invalid _meta field {META_VERSION:?}"),
                    ),
                );
            }
            if version != meta_version {
                return rpc_reply(400, error_response(id, -32020, &format!("Mcp-Protocol-Version header {version:?} does not match request {META_VERSION} {meta_version:?}")));
            }
        }
        if modern {
            if let Err(error) = standard_headers(request, method, params) {
                return rpc_reply(400, error_response(id, -32020, &error));
            }
        }
        if !notification {
            calls.push((id, method, params));
        }
    }
    if calls.is_empty() {
        return Exchange::Buffered(Response::from_data(Vec::new()).with_status_code(202));
    }
    let mut responses = Vec::with_capacity(calls.len());
    for (id, method, params) in calls {
        if modern {
            if let Err((status, error)) = sessionless(id, method, params, &version) {
                return response(status, error);
            }
        }
        if method == "subscriptions/listen" {
            let subscriptions = &params["notifications"];
            if !subscriptions.is_object() {
                return response(
                    400,
                    error_response(
                        id,
                        -32602,
                        "invalid params: missing required 'notifications' field",
                    ),
                );
            }
            return Exchange::Listen {
                id: id.clone(),
                tools: subscriptions["toolsListChanged"] == true,
            };
        }
        let mut response = answer(sender, actor, flavour, method, params);
        if modern {
            match response["error"]["code"].as_i64() {
                Some(-32601) => return self::response(404, envelope(id, response)),
                Some(-32602) => return self::response(400, envelope(id, response)),
                _ => {}
            }
            if response["result"].is_object() {
                if matches!(
                    method,
                    "server/discover"
                        | "tools/list"
                        | "tools/call"
                        | "prompts/list"
                        | "resources/list"
                        | "resources/templates/list"
                ) {
                    response["result"]["resultType"] = "complete".into();
                }
                response["result"]["_meta"]["io.modelcontextprotocol/serverInfo"] =
                    serde_json::json!({"name":"agentpack","version":"1"});
            }
        } else if method == "server/discover" {
            response = serde_json::json!({"error":{"code":-32601,"message":format!("{method:?} is only supported in protocol version >= {SESSIONLESS}")}});
        }
        responses.push(envelope(id, response));
    }
    let body = if batch {
        Value::Array(responses)
    } else {
        responses.remove(0)
    };
    response(200, body)
}

const SESSIONLESS: &str = "2026-07-28";
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_CLIENT: &str = "io.modelcontextprotocol/clientInfo";

fn validate_frame(message: &Value) -> Result<(), String> {
    let version = message["jsonrpc"].as_str().unwrap_or_default();
    if version != "2.0" {
        return Err(format!(
            "invalid message version tag {version:?}; expected \"2.0\""
        ));
    }
    let id = &message["id"];
    let kind = match id {
        Value::Bool(_) => Some("bool"),
        Value::Array(_) => Some("[]interface {}"),
        Value::Object(_) => Some("map[string]interface {}"),
        _ => None,
    };
    if let Some(kind) = kind {
        return Err(format!("parse error: invalid ID type {kind}"));
    }
    match message.get("method") {
        None if id.is_null() => Err("invalid request".into()),
        Some(value) if !value.is_string() && !value.is_null() => Err("invalid request".into()),
        _ => Ok(()),
    }
}

fn standard_headers(request: &Request, method: &str, params: &Value) -> Result<(), String> {
    let header = |name| {
        unique_header(request, name)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let actual = header("Mcp-Method");
    if actual.is_empty() {
        return Err("missing required Mcp-Method header".into());
    }
    if actual != method {
        return Err(format!("header mismatch: Mcp-Method header value '{actual}' does not match body value '{method}'"));
    }
    let key = match method {
        "tools/call" | "prompts/get" => "name",
        "resources/read" => "uri",
        _ => return Ok(()),
    };
    let actual = header("Mcp-Name");
    if actual.is_empty() {
        return Err(format!(
            "missing required Mcp-Name header for method {method:?}"
        ));
    }
    let expected = params[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("failed to extract name from parameters for method {method:?}"))?;
    if actual != expected {
        return Err(format!("header mismatch: Mcp-Name header value '{actual}' does not match body value '{expected}'"));
    }
    Ok(())
}

fn sessionless(
    id: &Value,
    method: &str,
    params: &Value,
    version: &str,
) -> Result<(), (u16, Value)> {
    let meta = &params["_meta"];
    if meta
        .get(META_CLIENT)
        .is_some_and(|client| !client.is_object() && !client.is_null())
    {
        return Err((
            400,
            error_response(id, -32602, &format!("invalid _meta field {META_CLIENT:?}")),
        ));
    }
    if !meta[META_CAPABILITIES].is_object() {
        return Err((
            400,
            error_response(
                id,
                -32602,
                &format!("missing or invalid _meta field {META_CAPABILITIES:?}"),
            ),
        ));
    }
    if version != SESSIONLESS {
        return Err((
            400,
            envelope(
                id,
                serde_json::json!({"error":{"code":-32022,"message":"unsupported protocol version","data":{"supported":SUPPORTED.split(',').collect::<Vec<_>>(),"requested":version}}}),
            ),
        ));
    }
    if matches!(
        method,
        "initialize"
            | "ping"
            | "logging/setLevel"
            | "resources/subscribe"
            | "resources/unsubscribe"
    ) {
        return Err((
            404,
            error_response(id, -32601, &format!("method not found: {method:?}")),
        ));
    }
    Ok(())
}

fn envelope(id: &Value, mut body: Value) -> Value {
    let object = body.as_object_mut().unwrap();
    object.insert("jsonrpc".into(), "2.0".into());
    if !id.is_null() {
        let id = id
            .as_f64()
            .map_or_else(|| id.clone(), |value| (value as i64).into());
        object.insert("id".into(), id);
    }
    body
}

fn error_response(id: &Value, code: i64, message: &str) -> Value {
    envelope(
        id,
        serde_json::json!({"error":{"code":code,"message":message}}),
    )
}

fn rpc_reply(status: u16, body: Value) -> Exchange {
    Exchange::Buffered(json_response(body.to_string()).with_status_code(status))
}

fn rejected(status: u16, message: &str) -> Exchange {
    Exchange::Buffered(text(status, message))
}

fn response(status: u16, body: Value) -> Exchange {
    Exchange::Buffered(add(
        json_response(body.to_string()).with_status_code(status),
        "Cache-Control",
        "no-cache, no-transform",
    ))
}

pub(super) enum Exchange {
    Buffered(Reply),
    Listen { id: Value, tools: bool },
}

pub(super) fn listen(sender: &Link, request: Request, id: Value, tools: bool, chat: bool) {
    let version = request.http_version().clone();
    let (mut trace, raw) = request.into_upgrade();
    let stream = || -> std::io::Result<()> {
        let mut out = raw.into_writer();
        let reply = add(
            add(
                Response::from_data(Vec::new()).with_chunked_threshold(0),
                "Content-Type",
                "text/event-stream",
            ),
            "Cache-Control",
            "no-cache, no-transform",
        );
        let reply = if chat {
            private_headers(reply, true)
        } else {
            secure_headers(reply, true)
        };
        trace
            .prepare(reply)
            .raw_print(&mut out, version, &[], true, None)?;
        out.flush()?;
        let mut chunks = chunked_transfer::Encoder::new(&mut out);
        let mut event = |value: Value| -> std::io::Result<()> {
            let data = format!("event: message\ndata: {value}\n\n");
            chunks.write_all(data.as_bytes())?;
            chunks.flush()?;
            chunks.get_mut().flush()?;
            trace.response_bytes += data.len() as u64;
            Ok(())
        };
        let notifications = if tools {
            serde_json::json!({"toolsListChanged": true})
        } else {
            serde_json::json!({})
        };
        event(
            serde_json::json!({"jsonrpc":"2.0","method":"notifications/subscriptions/acknowledged","params":{
                "notifications":notifications,"_meta":{"io.modelcontextprotocol/subscriptionId":id}
            }}),
        )?;
        if tools {
            // The gateway's catalogue is fixed for this process. Keep the stream open for the client.
            loop {
                std::thread::sleep(Duration::from_secs(2));
                chunks.write_all(b": ping\n\n")?;
                chunks.flush()?;
                chunks.get_mut().flush()?;
            }
        } else {
            event(
                serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"resultType":"complete","_meta":{
                    "io.modelcontextprotocol/subscriptionId":id,
                    "io.modelcontextprotocol/serverInfo":{"name":"agentpack","version":"1"}
                }}}),
            )?;
        }
        drop(chunks);
        out.flush()
    };
    if let Err(error) = stream() {
        if !matches!(
            error.kind(),
            std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        ) {
            sender
                .event
                .lock()
                .unwrap()
                .fail("MCP subscription stream write failed");
        }
    }
}

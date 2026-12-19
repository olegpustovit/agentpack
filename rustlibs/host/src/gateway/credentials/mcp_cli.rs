//! CLI commands for WP11 MCP credentials and bridge:
//!   ap mcp connections
//!   ap mcp login [--client-id C] [--header H] [--label L] [--var V...] [TARGET]
//!   ap mcp logout REF
//!   ap mcp approve REF MODULE
//!   ap mcp-bridge ID [--url URL] [--sse] [--header K=V...] [-- COMMAND...]

use super::mcp::{McpCredentialInfo, canonical_mcp_url};
use super::secrets::SecretsCodec;
use super::vault_fence::local_gateway_call;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
struct McpCredentialList {
    #[serde(default)]
    credentials: Vec<McpCredentialInfo>,
}

pub(crate) fn run_mcp(args: &[OsString]) -> Result<(), String> {
    let strs: Vec<String> = args
        .iter()
        .map(|s| {
            s.to_str()
                .map(str::to_owned)
                .ok_or_else(|| "invalid UTF-8 argument".to_owned())
        })
        .collect::<Result<_, _>>()?;
    let slice: Vec<&str> = strs.iter().map(String::as_str).collect();
    match slice.as_slice() {
        ["connections"] => run_connections(),
        ["logout", reference] => run_logout(reference),
        ["approve", reference, module] => run_approve(reference, module),
        ["login", rest @ ..] => run_login(rest),
        _ => Err("usage: ap mcp <connections|login|logout|approve> ...".into()),
    }
}

fn fetch_list() -> Result<McpCredentialList, String> {
    let body = local_gateway_call("GET", "/api/mcp/credentials", None)?;
    serde_json::from_str(&body).map_err(|e| format!("decode MCP credentials: {e}"))
}

fn find_credential(reference: &str) -> Result<McpCredentialInfo, String> {
    let list = fetch_list()?;
    let canonical = canonical_mcp_url(reference).ok();
    let matches: Vec<McpCredentialInfo> = list
        .credentials
        .into_iter()
        .filter(|c| {
            c.id == reference
                || c.label.eq_ignore_ascii_case(reference)
                || canonical.as_deref().is_some_and(|u| c.match_url == u)
        })
        .collect();
    match matches.len() {
        0 => Err(format!(
            "no MCP connection {reference:?}; see `agentpack mcp connections`"
        )),
        1 => Ok(matches.into_iter().next().unwrap()),
        n => Err(format!(
            "{reference:?} matches {n} connections; name one by label or ID"
        )),
    }
}

fn run_connections() -> Result<(), String> {
    let list = fetch_list()?;
    if list.credentials.is_empty() {
        println!("No MCP connections. Add one with `agentpack mcp login <server|url>`.");
        return Ok(());
    }
    println!("LABEL\tKIND\tSTATUS\tAPPLIES TO\tAPPROVED PLUGINS");
    for c in list.credentials {
        let target = if c.match_url.is_empty() {
            format!("credential = {:?} ({})", c.label, c.names.join(", "))
        } else {
            c.match_url
        };
        println!(
            "{}\t{}\t{}\t{}\t{}",
            c.label,
            c.kind,
            c.status,
            target,
            c.plugins.join(", ")
        );
    }
    Ok(())
}

fn run_logout(reference: &str) -> Result<(), String> {
    let cred = find_credential(reference)?;
    let enc = percent_encoding::utf8_percent_encode(&cred.id, percent_encoding::NON_ALPHANUMERIC);
    local_gateway_call("DELETE", &format!("/api/mcp/credentials/{enc}"), None)?;
    println!("Removed MCP connection {:?} on every node.", cred.label);
    Ok(())
}

fn run_approve(reference: &str, module: &str) -> Result<(), String> {
    let cred = find_credential(reference)?;
    let enc = percent_encoding::utf8_percent_encode(&cred.id, percent_encoding::NON_ALPHANUMERIC);
    let body = serde_json::to_vec(&json!({"module": module})).map_err(|e| e.to_string())?;
    local_gateway_call(
        "POST",
        &format!("/api/mcp/credentials/{enc}/approvals"),
        Some(&body),
    )?;
    println!(
        "Plugin {module} may now use MCP connection {:?}.",
        cred.label
    );
    Ok(())
}

fn read_secret_prompt(name: &str) -> Result<String, String> {
    if !io::stdin().is_terminal() {
        return Err("secret entry requires an interactive terminal".into());
    }
    let val = rpassword::prompt_password(format!("{name}: ")).map_err(|e| e.to_string())?;
    if val.is_empty() {
        return Err(format!("{name} is empty"));
    }
    Ok(val)
}

fn run_login(args: &[&str]) -> Result<(), String> {
    let mut label = String::new();
    let mut header: Option<String> = None;
    let mut client_id = String::new();
    let mut vars: Vec<String> = Vec::new();
    let mut target: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = args[i];
        if let Some(v) = a.strip_prefix("--label=") {
            label = v.to_owned();
        } else if a == "--label" {
            i += 1;
            label = (*args.get(i).ok_or("--label requires a value")?).to_owned();
        } else if let Some(v) = a.strip_prefix("--header=") {
            header = Some(v.to_owned());
        } else if a == "--header" {
            i += 1;
            header = Some((*args.get(i).ok_or("--header requires a value")?).to_owned());
        } else if let Some(v) = a.strip_prefix("--client-id=") {
            client_id = v.to_owned();
        } else if a == "--client-id" {
            i += 1;
            client_id = (*args.get(i).ok_or("--client-id requires a value")?).to_owned();
        } else if let Some(v) = a.strip_prefix("--var=") {
            vars.push(v.to_owned());
        } else if a == "--var" {
            i += 1;
            vars.push((*args.get(i).ok_or("--var requires a value")?).to_owned());
        } else if a.starts_with('-') {
            return Err(format!("unknown flag {a}"));
        } else if target.is_none() {
            target = Some(a.to_owned());
        } else {
            return Err(format!("unexpected argument {a}"));
        }
        i += 1;
    }
    if !vars.is_empty() {
        if target.is_some() || label.is_empty() {
            return Err("mcp login --var NAME... requires --label and no server".into());
        }
        let mut values = BTreeMap::new();
        for name in vars {
            let v = read_secret_prompt(&name)?;
            values.insert(name, v);
        }
        let payload = serde_json::to_vec(&json!({
            "kind": "env",
            "label": label,
            "values": values,
        }))
        .map_err(|e| e.to_string())?;
        local_gateway_call("POST", "/api/mcp/credentials", Some(&payload))?;
        println!(
            "Saved MCP connection {label:?} for every node. Local servers use it with credential = {label:?}."
        );
        return Ok(());
    }
    let url = target.ok_or("mcp login requires one server name or URL")?;
    let canonical = canonical_mcp_url(&url)?;
    if let Some(hdr) = header {
        let val = read_secret_prompt(&hdr)?;
        let mut values = BTreeMap::new();
        values.insert(hdr.clone(), val);
        let payload = serde_json::to_vec(&json!({
            "kind": "header",
            "url": canonical,
            "label": label,
            "values": values,
        }))
        .map_err(|e| e.to_string())?;
        local_gateway_call("POST", "/api/mcp/credentials", Some(&payload))?;
        println!("Saved the {hdr} header for {url} on every node.");
        return Ok(());
    }
    let payload = serde_json::to_vec(&json!({
        "url": canonical,
        "label": label,
        "client_id": client_id,
    }))
    .map_err(|e| e.to_string())?;
    let started_body = local_gateway_call("POST", "/api/mcp/logins", Some(&payload))?;
    let started: Value = serde_json::from_str(&started_body).map_err(|e| e.to_string())?;
    let login_id = started
        .get("login")
        .and_then(Value::as_str)
        .ok_or("missing login id")?;
    let auth_url = started
        .get("authorize_url")
        .and_then(Value::as_str)
        .ok_or("missing authorize_url")?;
    println!("Sign in to {url}:\n  {auth_url}");
    let deadline = Instant::now() + Duration::from_secs(600);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(1));
        let poll = local_gateway_call("GET", &format!("/api/mcp/logins/{login_id}"), None)?;
        let st: Value = serde_json::from_str(&poll).map_err(|e| e.to_string())?;
        match st.get("status").and_then(Value::as_str) {
            Some("connected") => {
                println!(
                    "Connected {url} for every node. Running agents pick it up on their next launch."
                );
                return Ok(());
            }
            Some("failed") => {
                return Err(st
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("MCP sign-in failed")
                    .to_owned());
            }
            _ => {}
        }
    }
    Err("the sign-in was not completed in time".into())
}

pub(crate) fn run_mcp_bridge(args: &[OsString]) -> ExitCode {
    match run_mcp_bridge_inner(args) {
        Ok(code) => ExitCode::from(code as u8),
        Err((code, msg)) => {
            let _ = writeln!(std::io::stderr().lock(), "agentpack mcp-bridge: {msg}");
            ExitCode::from(code as u8)
        }
    }
}

fn run_mcp_bridge_inner(args: &[OsString]) -> Result<i32, (i32, String)> {
    let mut id: Option<String> = None;
    let mut url: Option<String> = None;
    let mut sse = false;
    let mut extra_headers: BTreeMap<String, String> = BTreeMap::new();
    let mut command: Vec<OsString> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].to_string_lossy();
        if a == "--" {
            command = args[i + 1..].to_vec();
            break;
        } else if let Some(v) = a.strip_prefix("--url=") {
            url = Some(v.to_owned());
        } else if a == "--url" {
            i += 1;
            url = Some(
                args.get(i)
                    .ok_or((2, "--url requires a value".into()))?
                    .to_string_lossy()
                    .into_owned(),
            );
        } else if a == "--sse" {
            sse = true;
        } else if let Some(v) = a.strip_prefix("--header=") {
            if let Some((k, val)) = v.split_once('=') {
                extra_headers.insert(k.to_owned(), val.to_owned());
            }
        } else if a == "--header" {
            i += 1;
            let hv = args
                .get(i)
                .ok_or((2, "--header requires a value".into()))?
                .to_string_lossy();
            if let Some((k, val)) = hv.split_once('=') {
                extra_headers.insert(k.to_owned(), val.to_owned());
            }
        } else if id.is_none() {
            id = Some(a.into_owned());
        } else {
            return Err((
                2,
                "mcp-bridge requires a credential ID, then --url or -- COMMAND".into(),
            ));
        }
        i += 1;
    }
    let Some(cred_id) = id else {
        return Err((
            2,
            "mcp-bridge requires a credential ID, then --url or -- COMMAND".into(),
        ));
    };
    if url.is_some() == !command.is_empty() {
        return Err((2, "mcp-bridge requires --url or -- COMMAND".into()));
    }
    let enc = percent_encoding::utf8_percent_encode(&cred_id, percent_encoding::NON_ALPHANUMERIC);
    let chat = cred_id.strip_prefix("chat:");
    let secret: Value = if let Some(chat) = chat {
        let endpoint = url
            .as_deref()
            .and_then(|value| url::Url::parse(value).ok())
            .ok_or((2, "chat MCP bridge requires a loopback URL".into()))?;
        if !command.is_empty()
            || endpoint.scheme() != "http"
            || endpoint.host_str() != Some("127.0.0.1")
            || endpoint.port().is_none()
            || endpoint.path() != "/mcp"
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || !extra_headers.is_empty()
        {
            return Err((2, "chat MCP bridge requires a loopback URL".into()));
        }
        let home = crate::libraries::agentpack_home()
            .ok_or((1, "cannot find the Agentpack home".into()))?;
        let token = crate::gateway::worker_conversation::read_private_session_file(
            &home,
            chat,
            "tools.token",
        )
        .map_err(|_| (1, "chat MCP token is unavailable".into()))?;
        let token =
            String::from_utf8(token).map_err(|_| (1, "chat MCP token is invalid".into()))?;
        if token.split_once('.').is_none_or(|(id, secret)| {
            id != chat || secret.len() != 64 || !secret.bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            return Err((1, "chat MCP token is invalid".into()));
        }
        json!({"headers":{"Authorization":format!("Bearer {token}")}})
    } else {
        let secret_body =
            local_gateway_call("GET", &format!("/api/mcp/credentials/{enc}/secret"), None)
                .map_err(|e| (1, e))?;
        serde_json::from_str(&secret_body).map_err(|e| (1, e.to_string()))?
    };

    if !command.is_empty() {
        let mut cmd = Command::new(&command[0]);
        cmd.args(&command[1..]);
        let mut codec = SecretsCodec::load_pinned().ok();
        if let Some(env_obj) = secret.get("env").and_then(Value::as_object) {
            for (k, v) in env_obj {
                if let Some(val) = v.as_str() {
                    if let Some(c) = codec.as_mut() {
                        if let Ok(joined) = c.mcp_environment(k, val) {
                            if let Some((ek, ev)) = joined.split_once('=') {
                                cmd.env(ek, ev);
                                continue;
                            }
                        }
                    }
                    cmd.env(k, val);
                }
            }
        }
        let status = cmd.status().map_err(|e| (1, e.to_string()))?;
        return Ok(status.code().unwrap_or(1));
    }

    let endpoint = url.unwrap();
    let _ = sse;
    let mut headers: BTreeMap<String, String> = extra_headers;
    if let Some(hobj) = secret.get("headers").and_then(Value::as_object) {
        for (k, v) in hobj {
            if let Some(val) = v.as_str() {
                headers.insert(k.clone(), val.to_owned());
            }
        }
    }
    let mut generation = secret
        .get("generation")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let agent = if chat.is_some() {
        crate::gateway::lifecycle::local_client(Duration::from_secs(60))
    } else {
        ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(60)))
                .build(),
        )
    };
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| (1, e.to_string()))?;
        if line.trim().is_empty() {
            continue;
        }
        let mut attempt = 0;
        loop {
            let mut req = agent
                .post(&endpoint)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream");
            for (k, v) in &headers {
                req = req.header(k, v);
            }
            let mut resp = req.send(line.as_bytes()).map_err(|e| (1, e.to_string()))?;
            let status = resp.status().as_u16();
            if chat.is_none() && status == 401 && attempt == 0 {
                attempt += 1;
                let refresh_body = serde_json::to_vec(&json!({"generation": generation}))
                    .map_err(|e| (1, e.to_string()))?;
                if let Ok(refreshed) = local_gateway_call(
                    "POST",
                    &format!("/api/mcp/credentials/{enc}/refresh"),
                    Some(&refresh_body),
                ) {
                    if let Ok(v) = serde_json::from_str::<Value>(&refreshed) {
                        generation = v
                            .get("generation")
                            .and_then(Value::as_i64)
                            .unwrap_or(generation);
                        if let Some(hobj) = v.get("headers").and_then(Value::as_object) {
                            for (k, val) in hobj {
                                if let Some(s) = val.as_str() {
                                    headers.insert(k.clone(), s.to_owned());
                                }
                            }
                        }
                        continue;
                    }
                }
            }
            let body = resp
                .body_mut()
                .read_to_string()
                .map_err(|e| (1, e.to_string()))?;
            if !body.trim().is_empty() {
                writeln!(stdout, "{}", body.trim()).map_err(|e| (1, e.to_string()))?;
                stdout.flush().map_err(|e| (1, e.to_string()))?;
            }
            break;
        }
    }
    Ok(0)
}

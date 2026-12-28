//! `--global`: the local gateway keeps the global packages, so these commands only call its API.
use super::{document, mcp, Failure, Invocation, Value};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    time::Duration,
};

const ROUTE: &str = "/api/packages/global";

pub(super) fn run(inv: &Invocation) -> Result<(), Failure> {
    let action = inv.command.path;
    if inv.flag("global") != "true" {
        return Err(Failure::command(2, "the --owner flag requires --global"));
    }
    let args = inv.args()?;
    let project_only = [
        "definition-root",
        "env",
        "mode",
        "project-root",
        "workspace",
    ]
    .into_iter()
    .find(|flag| !inv.global(flag).is_empty())
    .or_else(|| {
        ["plugin", "allow-unpinned"]
            .into_iter()
            .find(|flag| inv.changed(flag))
    })
    // `mcp add --env NAME` without a value names an environment, as it does without --global.
    .or_else(|| {
        (action == "mcp add" && inv.values("env").any(|value| !value.contains('=')))
            .then_some("env")
    });
    if let Some(flag) = project_only {
        return Err(Failure::command(
            2,
            format!("the --{flag} flag does not apply to --global"),
        ));
    }
    let quiet = inv.global("quiet") == "true";
    let say = |line: String| {
        if !quiet {
            println!("{line}");
        }
    };
    match action {
        "add" | "mcp add" => {
            let owners = inv
                .values("owner")
                .map(owner)
                .collect::<Result<Vec<_>, _>>()?;
            let mut body = if action == "add" {
                let [spec] = args[..] else {
                    return Err(Failure::command(2, "add requires exactly one package spec"));
                };
                json!({"spec": spec})
            } else {
                let name = *args.first().ok_or("mcp add requires a name")?;
                let definition = mcp::cli_server(inv, &args)?;
                let mut server =
                    document::decode_toml(&format!("server = {definition}"))?["server"].take();
                server["name"] = name.into();
                json!({"server": server})
            };
            if !owners.is_empty() {
                body["scopes"] = owners
                    .iter()
                    .map(|owner| format!("github.com/{owner}"))
                    .collect();
            }
            let item = call("POST", ROUTE, Some(body))?;
            let loads = if owners.is_empty() {
                "everywhere".to_owned()
            } else {
                owners.join(", ")
            };
            say(format!(
                "Added global {} {:?} ({loads}).",
                kind(&item),
                text(&item, "name")
            ));
        }
        "remove" | "mcp remove" => {
            let [wanted] = args[..] else {
                return Err(Failure::command(
                    2,
                    format!("{action} --global requires one name"),
                ));
            };
            let items = items()?;
            let servers = action == "mcp remove";
            let matching: Vec<_> = items
                .iter()
                .filter(|item| (item["kind"] == "mcp") == servers && named(item, wanted))
                .collect();
            let noun = if servers { "MCP server" } else { "package" };
            let item = match matching[..] {
                [item] => item,
                [] => return Err(format!("no global {noun} named {wanted:?}").into()),
                _ => return Err(format!(
                    "several global {noun}s are named {wanted:?}; use the source it was added with"
                )
                .into()),
            };
            call("DELETE", &format!("{ROUTE}/{}", text(item, "id")), None)?;
            say(format!(
                "Removed global {} {:?}.",
                kind(item),
                text(item, "name")
            ));
        }
        _ => {
            if args.len() > 1 {
                return Err(Failure::command(
                    2,
                    "update --global takes at most one name",
                ));
            }
            let mut items = items()?;
            if let Some(wanted) = args.first() {
                items.retain(|item| named(item, wanted));
                if items.is_empty() {
                    return Err(format!("no global package named {wanted:?}").into());
                }
            }
            if items.is_empty() {
                say("No global packages.".into());
            }
            for item in items {
                let name = text(&item, "name");
                let path = format!("{ROUTE}/{}", text(&item, "id"));
                let updated = call("PATCH", &path, Some(json!({"update": true})))
                    .map_err(|error| format!("could not update {name:?}: {error}"))?;
                let state = if updated["lock"] == item["lock"] {
                    "is unchanged"
                } else {
                    "was updated"
                };
                say(format!("Global {} {name:?} {state}.", kind(&item)));
            }
        }
    }
    Ok(())
}

/// Sends an authenticated request to the loopback gateway named by Agentpack home.
pub fn local_gateway_call(
    method: &str,
    path: &str,
    json_body: Option<&[u8]>,
) -> Result<String, String> {
    if !path.starts_with('/') {
        return Err("gateway request requires an absolute path".into());
    }
    let home = crate::libraries::agentpack_home()
        .ok_or("cannot resolve Agentpack home; set AGENTPACK_HOME")?;
    let (address, secret) = load_gateway_record(&home)?;
    let url = format!("http://{address}{path}");
    let auth = format!("Bearer {secret}");
    // Adding a global package can download it before the request returns.
    let client = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(120)))
            .build(),
    );
    let mut response = match method {
        "GET" => client.get(&url).header("Authorization", &auth).call(),
        "POST" => {
            let req = client
                .post(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json");
            match json_body {
                Some(b) => req.send(b),
                None => req.send_empty(),
            }
        }
        "PUT" => {
            let req = client
                .put(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json");
            match json_body {
                Some(b) => req.send(b),
                None => req.send_empty(),
            }
        }
        "PATCH" => {
            let req = client
                .patch(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json");
            match json_body {
                Some(b) => req.send(b),
                None => req.send_empty(),
            }
        }
        "DELETE" => {
            let req = client.delete(&url).header("Authorization", &auth);
            if let Some(b) = json_body {
                req.header("Content-Type", "application/json")
                    .force_send_body()
                    .send(b)
            } else {
                req.call()
            }
        }
        _ => return Err(format!("unsupported HTTP method {method}")),
    }
    .map_err(|e| format!("gateway request {method} {path}: {e}"))?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    if status >= 400 {
        return Err(text.trim().to_owned());
    }
    Ok(text.trim_end().to_owned())
}

fn load_gateway_record(home: &Path) -> Result<(SocketAddr, String), String> {
    #[derive(Deserialize)]
    struct NodeRecord {
        address: SocketAddr,
        secret: String,
    }

    let data =
        crate::pack::checkout::metadata(&home.join("network/node.json"), 4096).map_err(|error| {
            match error.kind() {
                ErrorKind::NotFound => "gateway is stopped".into(),
                _ => format!("read gateway record: {error}"),
            }
        })?;
    let node: NodeRecord = serde_json::from_slice(&data).map_err(|_| "invalid gateway record")?;
    if node.address.ip() != Ipv4Addr::LOCALHOST
        || node.address.port() == 0
        || node.secret.len() != 64
        || !node.secret.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("invalid gateway record".into());
    }
    Ok((node.address, node.secret))
}

fn call(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let body = body.map(|body| body.to_string());
    // The CLI ends an error with its own period.
    let reply = local_gateway_call(method, path, body.as_deref().map(str::as_bytes))
        .map_err(|error| error.trim_end_matches('.').to_owned())?;
    if reply.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&reply).map_err(|_| "invalid local gateway response".into())
}

fn items() -> Result<Vec<Value>, String> {
    match call("GET", ROUTE, None)?["packages"].take() {
        Value::Array(items) => Ok(items),
        _ => Err("invalid local gateway response".into()),
    }
}

/// `acme` or `github.com/acme`.
fn owner(value: &str) -> Result<&str, Failure> {
    let name = value.strip_prefix("github.com/").unwrap_or(value);
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(Failure::command(
            2,
            "the --owner flag takes a GitHub owner such as acme or github.com/acme",
        ));
    }
    Ok(name)
}

/// A name, or for a package also the source it was added from or its owner/repo path.
fn named(item: &Value, wanted: &str) -> bool {
    text(item, "name").eq_ignore_ascii_case(wanted)
        || item["kind"] != "mcp"
            && (text(item, "spec") == wanted
                || text(item, "summary") == wanted.trim_start_matches("github.com/"))
}

fn kind(item: &Value) -> &str {
    match text(item, "kind") {
        "mcp" => "MCP server",
        other => other,
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

#[cfg(test)]
#[test]
fn global_commands_use_a_bounded_loopback_record() {
    let home = tempfile::tempdir().unwrap();
    let network = home.path().join("network");
    std::fs::create_dir(&network).unwrap();
    let path = network.join("node.json");
    let save = |address: &str, secret: &str| {
        std::fs::write(
            &path,
            json!({"address": address, "secret": secret}).to_string(),
        )
        .unwrap();
    };
    let secret = "ab".repeat(32);
    save("127.0.0.1:8080", &secret);
    let (address, token) = load_gateway_record(home.path()).unwrap();
    assert_eq!(address.to_string(), "127.0.0.1:8080");
    assert_eq!(token, secret);

    save("192.0.2.1:8080", &secret);
    assert!(load_gateway_record(home.path()).is_err());
    save("127.0.0.1:8080", &"a".repeat(4096));
    assert!(load_gateway_record(home.path()).is_err());
}

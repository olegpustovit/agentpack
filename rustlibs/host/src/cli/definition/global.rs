//! `--global`: the local gateway keeps the global packages, so these commands only call its API.
use super::{document, mcp, Failure, Invocation, Value};
use crate::gateway::credentials::vault_fence::local_gateway_call;
use serde_json::json;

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

use super::{Error, Lock, Manifest, ModeSelection, rejected};
use crate::cli::definition::mcp::{Entry, definition, merge_project, npm_argument};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub(super) const FILE: &str = "mcp-code-servers.json";
pub(super) const PENDING: &str = ".mcp-code-servers.json";

pub(super) fn finish(
    mut entries: BTreeMap<String, Entry>,
    workspace: &Path,
    manifest: Option<&Manifest>,
    mode: &ModeSelection<'_>,
    lock: &Lock,
) -> Result<BTreeMap<String, Entry>, Error> {
    merge_project(
        &mut entries,
        workspace,
        manifest
            .and_then(|m| m.mcp.as_ref())
            .unwrap_or(&Value::Null),
    );
    entries.retain(|name, _| {
        let matches = |selector: &String| {
            selector
                .trim()
                .strip_prefix("mcp:")
                .is_some_and(|s| s.trim() == name)
        };
        mode.0.is_none_or(|mode| {
            !mode.disable.iter().any(matches)
                && (mode.base == "all" || mode.enable.iter().any(matches))
        })
    });
    for (name, entry) in &mut entries {
        if entry.server["disabled"] == true {
            continue;
        }
        pin_npm(name, &mut entry.server, &lock.mcp_servers);
    }
    Ok(entries)
}

fn pin_npm(name: &str, server: &mut Value, pins: &[Value]) {
    let Some(command) = server["command"].as_str() else {
        return;
    };
    let Some(pin) = pins.iter().find(|pin| pin["name"] == name) else {
        return;
    };
    if pin["launcher"] != "npm"
        || pin["status"] != "pinned"
        || pin["definition"] != definition(server)
    {
        return;
    }
    let (Some(package), Some(version), Some(requested)) = (
        pin["package"].as_str(),
        pin["version"].as_str(),
        pin["requested"].as_str(),
    ) else {
        return;
    };
    let program = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let program = [".cmd", ".exe", ".bat"]
        .iter()
        .find_map(|suffix| program.strip_suffix(suffix))
        .unwrap_or(&program);
    let Some(args) = server["args"].as_array() else {
        return;
    };
    let Some(values) = args.iter().map(Value::as_str).collect::<Option<Vec<_>>>() else {
        return;
    };
    let Some(Some(arg)) = npm_argument(program, &values) else {
        return;
    };
    if arg != requested {
        return;
    }
    // The parser returns a slice of the original argument, even when a flag value is identical.
    let index = values
        .iter()
        .position(|value| std::ptr::eq(*value, arg))
        .unwrap();
    server["args"][index] = format!("{package}@{version}").into();
}

#[derive(Default, Serialize)]
struct Server<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    credential: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sse: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    headers: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    env: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    module: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    oauth: bool,
}

pub(super) fn stage(
    root: &Path,
    target: &str,
    entries: BTreeMap<String, Entry>,
) -> Result<(), Error> {
    let mut servers = BTreeMap::new();
    for (name, entry) in &entries {
        let v = &entry.server;
        if v["disabled"] == true {
            continue;
        }
        let value = |key| v[key].as_str().filter(|s| !s.is_empty());
        let (url, command) = (value("url"), value("command"));
        if url.is_some() == command.is_some() {
            continue;
        }
        let object = |key| {
            v.get(key)
                .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
        };
        servers.insert(
            name,
            Server {
                credential: value("credential"),
                url,
                command,
                sse: value("type").is_some_and(|s| s.eq_ignore_ascii_case("sse")),
                headers: object("headers"),
                args: v
                    .get("args")
                    .filter(|v| v.as_array().is_some_and(|a| !a.is_empty())),
                env: object("env"),
                cwd: value("cwd"),
                module: entry.module.as_deref(),
                oauth: !v["oauth"].is_null(),
            },
        );
    }
    if servers.is_empty() {
        return Ok(());
    }
    let path = root.join(PENDING);
    let contents = serde_json::to_string(&BTreeMap::from([(target, servers)]))
        .map_err(|_| rejected("encode staged MCP servers"))?;
    if contents.len() > 1 << 20 {
        return Err(rejected("staged MCP configuration exceeds 1 MiB"));
    }
    crate::launch::files::write_private(&path, crate::pm::go_json_escapes(&contents).as_bytes())
        .map_err(rejected)
}

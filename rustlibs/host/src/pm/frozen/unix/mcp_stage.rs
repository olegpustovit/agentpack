use super::{Error, Manifest, Selection, rejected};
use crate::cli::definition::mcp::{Entry, apply_enabled, authored_entries, manifest_entries};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

pub(super) const FILE: &str = "mcp-code-servers.json";
pub(super) const PENDING: &str = ".mcp-code-servers.json";

pub(super) fn native_server(entry: &Entry) -> bool {
    let server = &entry.server;
    entry.module.is_none()
        && server["credential"].as_str().is_none_or(str::is_empty)
        && (server["command"].as_str().is_some() && server["url"].is_null() && server["oauth"].is_null()
            || server["url"].as_str().is_some() && server["command"].is_null())
}

pub(super) fn finish(
    mut entries: BTreeMap<String, Entry>,
    authored: Option<&Value>,
    manifest: Option<&Manifest>,
    mode: &Selection,
) -> BTreeMap<String, Entry> {
    let project = manifest.and_then(|m| m.mcp.as_ref()).unwrap_or(&Value::Null);
    manifest_entries(&mut entries, project);
    if let Some(authored) = authored.filter(|_| mode.authored("mcp.json")) {
        authored_entries(&mut entries, authored);
    }
    apply_enabled(&mut entries, project);
    entries.retain(|name, _| mode.mcp(name));
    entries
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

pub(super) fn publish(pending: &Path, bundle: &Path, target: &str) -> Result<(), Error> {
    use crate::launch::mcp::CodeServer;
    let Some(staged) = crate::launch::files::read_regular(pending)? else { return Ok(()); };
    let target_file = bundle.join(FILE);
    fs::create_dir_all(bundle).map_err(|error| super::io_error(bundle, error))?;
    if let Some(native) = crate::launch::files::read_regular(&target_file)? {
        type Servers = BTreeMap<String, BTreeMap<String, CodeServer>>;
        let decode = |bytes: &[u8]| serde_json::from_slice::<Servers>(bytes).map_err(|_| rejected("invalid staged MCP servers"));
        let mut staged = decode(&staged)?;
        let mut native = decode(&native)?;
        if let Some(entries) = native.remove(target) {
            staged.entry(target.to_owned()).or_default().extend(entries);
        }
        let encoded = serde_json::to_string(&staged).map_err(|_| rejected("encode staged MCP servers"))?;
        crate::launch::files::write_private(&target_file, crate::pm::go_json_escapes(&encoded).as_bytes())?;
        fs::remove_file(pending).map_err(|error| super::io_error(pending, error))?;
    } else {
        fs::rename(pending, &target_file).map_err(|error| super::io_error(&target_file, error))?;
    }
    Ok(())
}

use super::*;
use crate::cli::definition::{self, LOCK};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike};

type Error = (u16, &'static str);
const INVALID: Error = (
    400,
    "each MCP server needs a name and either a command or a URL",
);
const FAILED: Error = (500, "gateway operation failed");
const CHANGED: Error = (
    409,
    "the MCP server changed. Reopen Project Settings and choose it again",
);

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    name: String,
    command: String,
    args: Vec<String>,
    cwd: Option<String>,
    url: String,
    #[serde(rename = "type")]
    transport: String,
}

impl Server {
    pub fn validate(&self) -> Result<(), Error> {
        if self.name.trim().is_empty()
            || self.command.trim().is_empty() == self.url.trim().is_empty()
        {
            return Err(INVALID);
        }
        if !self.url.is_empty() {
            let url = url::Url::parse(&self.url)
                .map_err(|_| (400, "MCP server URL must be http(s) without credentials"))?;
            if !matches!(url.scheme(), "https" | "http")
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err((400, "MCP server URL must be http(s) without credentials"));
            }
            if !matches!(self.transport.as_str(), "" | "http" | "sse")
                || !self.args.is_empty()
                || self.cwd.is_some()
            {
                return Err(INVALID);
            }
        } else if !self.transport.is_empty() {
            return Err(INVALID);
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginLogin {
    pub module: String,
    pub url: String,
    #[serde(default)]
    pub credential: String,
}

fn verified_lock(
    pm: &mut crate::libraries::Handle,
    home: &Path,
    root: &Path,
) -> Result<Option<Lock>, Error> {
    let lock = definition::lock::load(pm, root).map_err(|_| FAILED)?;
    if let Some(lock) = &lock {
        definition::fetch_missing(pm, home, lock)
            .map_err(|_| (503, "A package this project pins could not be downloaded. Check this machine's GitHub access and try again."))?;
        for pin in &lock.packages {
            definition::package::verify(pm, home, pin).map_err(|_| FAILED)?;
        }
    }
    Ok(lock)
}

pub fn project_entries(
    home: &Path,
    workspace: &Path,
    root: &Path,
) -> Result<BTreeMap<String, Entry>, Error> {
    let mut pm = definition::libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| FAILED)?;
    let lock = verified_lock(&mut pm, home, root)?
        .unwrap_or_else(|| definition::lock::empty(base(workspace), "0.0.1"));
    let text = definition::read(&root.join(MANIFEST)).map_err(|_| FAILED)?;
    let project = definition::document::decode_toml(text.as_deref().unwrap_or_default())
        .map_err(|_| FAILED)?;
    Ok(entries(home, workspace, &lock, &project))
}

pub fn apply(
    home: &Path,
    workspace: &Path,
    root: &Path,
    servers: &[Server],
    remove: &[String],
    rename: &BTreeMap<String, String>,
    enabled: &BTreeMap<String, bool>,
    plugin_logins: &BTreeMap<String, PluginLogin>,
) -> Result<(), Error> {
    let edited =
        !servers.is_empty() || !remove.is_empty() || !rename.is_empty() || !enabled.is_empty();
    if !edited && plugin_logins.is_empty() {
        return Ok(());
    }
    let mut pm = definition::libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| FAILED)?;
    let original = definition::read(&root.join(MANIFEST)).map_err(|_| FAILED)?;
    if original.is_none()
        && plugin_logins.is_empty()
        && servers.is_empty()
        && rename.is_empty()
        && enabled.is_empty()
    {
        return Ok(());
    }
    let text = original.unwrap_or_else(|| definition::stub(base(workspace), "0.0.1"));
    let mut document = text.parse::<DocumentMut>().map_err(|_| FAILED)?;
    let mut lock = verified_lock(&mut pm, home, root)?;
    if lock.is_none() && crate::pack::path_base(home, root, workspace) != root {
        lock = Some(definition::lock::empty(base(workspace), "0.0.1"));
    }
    let project = definition::document::decode_toml(&text).map_err(|_| FAILED)?;
    let empty = definition::lock::empty(base(workspace), "0.0.1");
    let plan = entries(home, workspace, lock.as_ref().unwrap_or(&empty), &project);
    if !edited {
        return validate_plugin_logins(&plan, plugin_logins);
    }
    let mut new = BTreeSet::new();
    for (old, name) in rename {
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err((
                400,
                "MCP server names must contain only letters, numbers, hyphens, or underscores",
            ));
        }
        if !plan
            .get(old)
            .is_some_and(|entry| entry.source == "manifest")
        {
            return Err((
                400,
                "Only servers defined in the project manifest can be renamed",
            ));
        }
        let conflict = plan
            .keys()
            .map(String::as_str)
            .chain(definition::document::table(&project["mcp"]["servers"]).map(|(name, _)| name))
            .any(|existing| existing != old && existing.eq_ignore_ascii_case(name));
        if conflict
            || !new.insert(name.to_ascii_lowercase())
            || old != name && project["mcp"]["enabled"].get(name).is_some()
        {
            return Err((400, "MCP server name is already in use"));
        }
    }
    let mcp = table(document.as_table_mut(), "mcp")?;
    let authored = table(mcp, "servers")?;
    for (old, name) in rename {
        let previous = authored.remove(old).ok_or(CHANGED)?;
        authored.insert(name, previous);
    }
    for name in remove {
        authored.remove(name);
    }
    for server in servers {
        server.validate()?;
        let existing = project["mcp"]["servers"].get(&server.name).or_else(|| {
            rename
                .iter()
                .find(|(_, name)| *name == &server.name)
                .and_then(|(old, _)| project["mcp"]["servers"].get(old))
        });
        let mut table = match authored.get(&server.name).cloned() {
            Some(Item::Value(toml_edit::Value::InlineTable(value))) => value,
            Some(Item::Table(value)) => value.into_inline_table(),
            Some(_) => return Err(FAILED),
            None => InlineTable::new(),
        };
        if let Some(existing) = existing {
            let authored_url = existing["url"].as_str().unwrap_or_default();
            let authored_cmd = existing["command"].as_str().unwrap_or_default();
            let private = ["headers", "env", "oauth", "credential"]
                .iter()
                .any(|key| existing.get(key).is_some());
            if private && (authored_url != server.url || authored_cmd != server.command) {
                return Err((400,"changing the endpoint of a server with private configuration requires editing agentpack.toml"));
            }
        }
        for field in ["type", "url", "command", "args"] {
            table.remove(field);
        }
        if server.url.is_empty() {
            table.insert("command", server.command.as_str().into());
            if !server.args.is_empty() {
                let args: Array = server.args.iter().map(String::as_str).collect();
                table.insert("args", args.into());
            }
        } else {
            table.insert(
                "type",
                if server.transport.is_empty() {
                    "http"
                } else {
                    &server.transport
                }
                .into(),
            );
            table.insert("url", server.url.as_str().into());
        }
        if let Some(cwd) = &server.cwd {
            if cwd.is_empty() {
                table.remove("cwd");
            } else {
                table.insert("cwd", cwd.as_str().into());
            }
        }
        authored.insert(&server.name, Item::Value(table.into()));
    }
    let valid: BTreeSet<_> = authored
        .iter()
        .map(|(name, _)| name.to_owned())
        .chain(
            plan.iter()
                .filter(|(_, entry)| entry.source != "manifest")
                .map(|(name, _)| name.clone()),
        )
        .collect();
    if enabled.keys().any(|name| !valid.contains(name)) {
        return Err(CHANGED);
    }
    let removed = |name: &str| remove.iter().any(|key| key == name)
        && project["mcp"]["servers"].get(name).is_some() && !valid.contains(name);
    if let Some(overrides) = mcp.get_mut("enabled").and_then(Item::as_table_like_mut) {
        for name in remove.iter().filter(|name| removed(name)) {
            overrides.remove(name);
        }
    }
    if !rename.is_empty() || !enabled.is_empty() {
        let overrides = table(mcp, "enabled")?;
        for (old, name) in rename {
            if let Some(value) = overrides.remove(old) {
                overrides.insert(name, value);
            }
        }
        for (name, value) in enabled {
            overrides.insert(name, toml_edit::value(*value));
        }
    }
    if !remove.is_empty() {
        if let Some(modes) = document.get_mut("modes").and_then(Item::as_table_like_mut) {
            for (_, mode) in modes.iter_mut() {
                for field in ["enable", "disable"] {
                    if let Some(list) = mode.get_mut(field).and_then(Item::as_array_mut) {
                        list.retain(|v| !v.as_str().and_then(|s| s.trim().strip_prefix("mcp:"))
                            .is_some_and(|name| removed(name.trim())));
                    }
                }
            }
        }
    }
    let after = document.to_string();
    decode_manifest(&mut pm, &after, base(root)).map_err(|_| FAILED)?;
    let authored = definition::document::decode_toml(&after).map_err(|_| FAILED)?;
    let collection = entries(home, workspace, lock.as_ref().unwrap_or(&empty), &authored);
    validate_plugin_logins(&collection, plugin_logins)?;
    if let Some(lock) = &mut lock {
        for record in &mut lock.mcp_servers {
            if record["source"] == "manifest" {
                if let Some(name) = record["name"].as_str().and_then(|name| rename.get(name)) {
                    record["name"] = name.clone().into();
                }
            }
        }
        lock.mcp_servers = records(
            collection,
            std::mem::take(&mut lock.mcp_servers),
            Pin {
                resolve: !servers.is_empty(),
                ..Pin::default()
            },
        )
        .map_err(|_| FAILED)?;
    }
    if after != text {
        atomic(&root.join(MANIFEST), &after).map_err(|_| FAILED)?;
    }
    if let Some(lock) = lock {
        if !root.join(LOCK).is_file()
            || !servers.is_empty()
            || !remove.is_empty()
            || !rename.is_empty()
        {
            lock.save(root).map_err(|_| FAILED)?;
        }
    }
    Ok(())
}

fn validate_plugin_logins(
    plan: &BTreeMap<String, Entry>,
    logins: &BTreeMap<String, PluginLogin>,
) -> Result<(), Error> {
    for (name, login) in logins {
        let entry = plan
            .get(name)
            .filter(|entry| entry.module.as_deref() == Some(login.module.as_str()))
            .ok_or(CHANGED)?;
        if plugin_login_url(entry).as_deref() != Some(login.url.as_str()) {
            return Err(CHANGED);
        }
    }
    Ok(())
}

pub fn plugin_login_url(entry: &Entry) -> Option<String> {
    let server = &entry.server;
    if entry.source != "plugin"
        || present(&server["credential"])
        || server["headers"].as_object().is_some_and(|headers| {
            headers.keys().any(|key| key.eq_ignore_ascii_case("authorization"))
        })
    {
        return None;
    }
    let raw = server["url"].as_str()?;
    let url = url::Url::parse(raw.trim()).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some_and(|query| !query.is_empty())
    {
        return None;
    }
    canonical_mcp_url(raw).ok()
}

pub fn canonical_mcp_url(raw: &str) -> Result<String, String> {
    let parsed = url::Url::parse(raw.trim()).map_err(|_| "invalid MCP server URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("MCP server URL must use http or https".into());
    }
    let host = parsed
        .host_str()
        .ok_or("MCP server URL requires a host")?
        .to_ascii_lowercase();
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = parsed.path().trim_end_matches('/');
    Ok(format!("{}://{host}{port}{path}", parsed.scheme()))
}

pub(in crate::cli::definition) fn table<'a>(parent: &'a mut dyn TableLike, name: &str) -> Result<&'a mut dyn TableLike, Error> {
    if !parent.contains_key(name) {
        parent.insert(name, Item::Table(Table::new()));
    }
    parent
        .get_mut(name)
        .and_then(Item::as_table_like_mut)
        .ok_or(FAILED)
}

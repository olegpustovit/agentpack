use super::{login_url, CodeServer, LocalServer};
use crate::cli::definition::mcp::{settings::PluginLogin, Entry};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};

#[derive(Default, Deserialize)]
struct Index {
    credentials: Vec<Credential>,
}

#[derive(Deserialize)]
struct Credential {
    id: String,
    label: String,
    kind: String,
    #[serde(rename = "match", default)]
    url: String,
    #[serde(default)]
    plugins: Vec<String>,
}

fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    let Some(bytes) = crate::launch::files::read_regular(path)? else {
        return Ok(T::default());
    };
    serde_json::from_slice::<Option<T>>(&bytes)
        .map(Option::unwrap_or_default)
        .map_err(|_| format!("invalid MCP settings at {}", path.display()))
}

pub fn apply(
    home: &Path,
    state: &Path,
    mut entries: BTreeMap<String, Entry>,
    project: Option<&Value>,
) -> Result<Option<Value>, String> {
    if entries.is_empty() {
        return Ok(None);
    }
    let index: Index = read(&home.join("mcp-credentials.json"))?;
    let urls: BTreeMap<String, String> = read(&state.join("mcp-logins.json"))?;
    let plugins: BTreeMap<String, PluginLogin> = read(&state.join("mcp-plugin-logins.json"))?;
    let mut servers = BTreeMap::new();
    let mut bridges = BTreeMap::new();
    let mut modules = BTreeMap::new();
    let mut executable = None;
    for (name, entry) in &mut entries {
        if let Some(module) = &entry.module {
            modules.insert(name.clone(), module.clone());
        }
        let server = &mut entry.server;
        let mut disabled = project
            .and_then(|mcp| mcp["enabled"].get(name))
            .and_then(Value::as_bool)
            .map(|enabled| !enabled)
            .or_else(|| server["disabled"].as_bool());
        if disabled == Some(true) {
            server["disabled"] = true.into();
            if let Some(server) = server.as_object_mut() {
                server.remove("credential");
            }
            servers.insert(name, std::mem::take(server));
            continue;
        }
        let url = server["url"].as_str().filter(|_| server["command"].as_str().is_none());
        // A global package's login may have been deleted since: stage it as if it had none.
        let credential = server["credential"].as_str().filter(|id| {
            !id.is_empty()
                && (entry.source != "global"
                    || index.credentials.iter().any(|row| row.id == *id || row.label.eq_ignore_ascii_case(id)))
        });
        let has_auth = server["headers"].as_object().is_some_and(|headers| {
            headers
                .keys()
                .any(|key| key.eq_ignore_ascii_case("authorization"))
        });
        let canonical = url
            .filter(|_| !has_auth && credential.is_none())
            .and_then(|url| login_url(url).ok());
        let scoped = plugins
            .get(name)
            .filter(|login| {
                entry.module.as_ref() == Some(&login.module)
                    && canonical
                        .as_ref()
                        .is_some_and(|url| !url.contains('?') && &login.url == url)
            })
            .map(|login| login.credential.as_str())
            .filter(|id| !id.is_empty());
        let requested = canonical
            .as_ref()
            .and_then(|url| urls.get(url))
            .map(String::as_str);
        let chosen = if let Some(id) = credential {
            index
                .credentials
                .iter()
                .find(|row| row.id == id)
                .or_else(|| index.credentials.iter().find(|row| row.label.eq_ignore_ascii_case(id)))
        } else if let Some(url) = canonical.as_ref() {
            let mut matching = index
                .credentials
                .iter()
                .filter(|row| row.kind != "env" && &row.url == url);
            let first = matching.next();
            let mut all = first.into_iter().chain(matching);
            if let Some(id) = scoped {
                all.find(|row| row.id == id)
            } else {
                requested
                    .and_then(|id| all.find(|row| row.id == id))
                    .or(first)
            }
        } else {
            None
        };
        if scoped.is_some() && chosen.is_none() {
            disabled = Some(true);
        }
        if let Some(row) = chosen.filter(|row| {
            entry
                .module
                .as_ref()
                .is_none_or(|module| scoped == Some(&row.id) || row.plugins.contains(module))
        }) {
            let executable = executable.get_or_insert_with(|| {
                super::BRIDGE_PROGRAM.get().cloned().unwrap_or_else(|| {
                    crate::launch::resolve_binary("", "autocode")
                        .unwrap_or_else(|_| "autocode".into())
                })
            });
            let mut args = vec!["mcp-bridge".to_owned(), row.id.clone()];
            if let Some(url) = url.filter(|_| row.kind != "env") {
                // The bridge fetches the credential from the local gateway for the bound account.
                login_url(url)?;
                args.extend(["--url".into(), url.into()]);
                let sse = server["type"]
                    .as_str()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("sse"));
                if sse {
                    args.push("--sse".into());
                }
                let mut code_headers = BTreeMap::new();
                if let Some(headers) = server["headers"].as_object() {
                    for (key, value) in headers {
                        let value = value.as_str().ok_or("invalid MCP header value")?;
                        args.extend(["--header".into(), format!("{key}={value}")]);
                        code_headers.insert(key.clone(), value.into());
                    }
                }
                bridges.insert(
                    name.clone(),
                    CodeServer {
                        credential: row.id.clone(),
                        url: url.into(),
                        sse,
                        headers: code_headers,
                        ..CodeServer::default()
                    },
                );
                *server = json!({"command":executable,"args":args});
            } else if let Some(command) = server["command"].as_str().filter(|_| row.kind == "env") {
                args.extend(["--".into(), command.into()]);
                if let Some(arguments) = server["args"].as_array() {
                    for argument in arguments {
                        args.push(argument.as_str().ok_or("invalid MCP argument")?.into());
                    }
                }
                let mut bridge = json!({"command":executable,"args":args});
                for field in ["cwd", "env"] {
                    if let Some(value) = server.get(field) {
                        bridge[field] = value.clone();
                    }
                }
                let local: LocalServer = serde_json::from_value(server.clone())
                    .map_err(|_| "invalid MCP command configuration")?;
                let mut code = CodeServer::from(local);
                code.credential = row.id.clone();
                bridges.insert(name.clone(), code);
                *server = bridge;
            }
        }
        if let Some(server) = server.as_object_mut() {
            server.remove("credential");
        }
        if let Some(disabled) = disabled {
            server["disabled"] = disabled.into();
        }
        servers.insert(name, std::mem::take(server));
    }
    Ok(Some(
        json!({"servers":servers, "bridges":bridges, "modules":modules}),
    ))
}

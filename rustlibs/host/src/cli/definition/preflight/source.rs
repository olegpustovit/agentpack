use super::contract::Contract;
use crate::cli::definition::{document, lock::Lock};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{borrow::Cow, collections::BTreeMap};

#[derive(Serialize)]
struct Source<'a> {
    version: &'static str,
    manifest: Manifest<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contract: Option<&'a Contract>,
    packages: Vec<Package<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    disabled_plugins: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mcp_servers: Vec<LockedServer<'a>>,
}

#[derive(Serialize)]
struct Manifest<'a> {
    name: &'a str,
    version: &'a str,
    description: &'a str,
    dependencies: BTreeMap<&'a str, Dependency<'a>>,
    mcp_servers: BTreeMap<&'a str, Server<'a>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    mcp_enabled: BTreeMap<&'a str, bool>,
    modes: BTreeMap<&'a str, Mode<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Mode<'a> {
    base: &'a str,
    enable: Option<Vec<&'a str>>,
    disable: Option<Vec<&'a str>>,
}

#[derive(Serialize)]
struct Dependency<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    short: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    local: bool,
}

#[derive(Serialize)]
struct Server<'a> {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    args: Vec<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    env_names: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disabled: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    header_keys: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    oauth: Option<OAuth<'a>>,
}

#[derive(Serialize)]
struct OAuth<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    client_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    callback_port: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    scopes: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata_url: Option<Cow<'a, str>>,
}

#[derive(Serialize)]
struct Package<'a> {
    module: &'a str,
    kind: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    direct: bool,
    #[serde(skip_serializing_if = "str::is_empty")]
    commit: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    content_hash: &'a str,
}

#[derive(Serialize)]
struct LockedServer<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    source: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    launcher: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    status: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    package: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    version: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    integrity: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    allow_unpinned: bool,
    #[serde(skip_serializing_if = "str::is_empty")]
    bin: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    tree_digest: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tree: Vec<LockedPackage<'a>>,
}

#[derive(Serialize)]
struct LockedPackage<'a> {
    path: &'a str,
    version: &'a str,
    integrity: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    optional: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    os: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cpu: Vec<&'a str>,
}

pub(super) fn digest(
    project: &Value,
    lock: &Lock,
    contract: Option<&Contract>,
) -> Result<String, String> {
    let dependencies = document::table(&project["dependencies"])
        .map(|(name, dependency)| {
            let table = &dependency["table"];
            (
                name,
                Dependency {
                    short: text(dependency, "short"),
                    commit: table["commit"].as_str(),
                    tag: table["tag"].as_str(),
                    branch: table["branch"].as_str(),
                    version: table["version"].as_str(),
                    local: table["path"].is_string(),
                },
            )
        })
        .collect();
    let modes = document::table(&project["modes"])
        .map(|(name, mode)| {
            (
                name,
                Mode {
                    base: text(mode, "base"),
                    enable: mode["enable"]
                        .as_array()
                        .map(|_| document::strings(&mode["enable"]).collect()),
                    disable: mode["disable"]
                        .as_array()
                        .map(|_| document::strings(&mode["disable"]).collect()),
                },
            )
        })
        .collect();
    let mcp_servers = document::table(&project["mcp"]["servers"])
        .map(|(name, server)| (name, server_shape(server)))
        .collect();
    let mcp_enabled = document::table(&project["mcp"]["enabled"])
        .filter_map(|(name, value)| value.as_bool().map(|enabled| (name, enabled)))
        .collect();
    let manifest = Manifest {
        name: if project["nameDeclared"] == true {
            text(project, "name")
        } else {
            ""
        },
        version: text(project, "version"),
        description: text(project, "description"),
        dependencies,
        mcp_servers,
        mcp_enabled,
        modes,
    };
    let mut packages: Vec<_> = lock
        .packages
        .iter()
        .map(|package| Package {
            module: &package.module,
            kind: &package.kind,
            direct: package.direct,
            commit: &package.commit,
            content_hash: &package.content_hash,
        })
        .collect();
    packages.sort_by_key(|pkg| pkg.module);
    let mut mcp_servers: Vec<_> = lock.mcp_servers.iter().map(locked_server).collect();
    mcp_servers.sort_by_key(|server| server.name);
    let envelope = Source {
        version: "agentpack-source-v1",
        manifest,
        contract,
        packages,
        disabled_plugins: sorted_strings(&lock.config["disabledPlugins"]),
        mcp_servers,
    };
    let json = serde_json::to_string(&envelope).map_err(|error| error.to_string())?;
    let digest = Sha256::digest(crate::pm::go_json_escapes(&json));
    Ok(format!("sha256-source-v1:{}", super::super::hex(&digest)))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn sorted_strings(value: &Value) -> Vec<&str> {
    let mut strings: Vec<_> = document::strings(value).collect();
    strings.sort_unstable();
    strings
}

fn locked_server(record: &Value) -> LockedServer<'_> {
    let mut tree: Vec<_> = record["tree"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| LockedPackage {
            path: text(entry, "path"),
            version: text(entry, "version"),
            integrity: text(entry, "integrity"),
            optional: entry["optional"] == true,
            os: sorted_strings(&entry["os"]),
            cpu: sorted_strings(&entry["cpu"]),
        })
        .collect();
    tree.sort_by_key(|entry| entry.path);
    LockedServer {
        name: text(record, "name"),
        source: text(record, "source"),
        launcher: text(record, "launcher"),
        status: text(record, "status"),
        package: text(record, "package"),
        version: text(record, "version"),
        integrity: text(record, "integrity"),
        allow_unpinned: record["allowUnpinned"] == true,
        bin: text(record, "bin"),
        tree_digest: text(record, "treeDigest"),
        tree,
    }
}

fn server_shape(value: &Value) -> Server<'_> {
    let oauth = &value["oauth"];
    let oauth_field = |camel, snake| oauth.get(camel).unwrap_or(&oauth[snake]);
    Server {
        kind: value["type"].as_str(),
        command: value["command"].as_str().map(portable_path),
        args: redact_args(document::strings(&value["args"])),
        env_names: document::table(&value["env"]).map(|(key, _)| key).collect(),
        url: value["url"].as_str().map(redact_url),
        disabled: value["disabled"].as_bool(),
        header_keys: document::table(&value["headers"])
            .map(|(key, _)| key)
            .collect(),
        cwd: value["cwd"]
            .as_str()
            .filter(|cwd| !absolute(cwd))
            .map(clean_relative),
        oauth: oauth.is_object().then(|| OAuth {
            client_id: oauth_field("clientId", "client_id")
                .as_str()
                .unwrap_or_default(),
            callback_port: oauth_field("callbackPort", "callback_port")
                .as_i64()
                .filter(|port| *port != 0),
            scopes: document::strings(&oauth["scopes"]).collect(),
            metadata_url: oauth_field("metadataUrl", "metadata_url")
                .as_str()
                .filter(|url| !url.is_empty())
                .map(redact_url),
        }),
    }
}

fn absolute(value: &str) -> bool {
    value.starts_with('/')
        || matches!(
            value.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        )
        || cfg!(windows) && std::path::Path::new(value).is_absolute()
}

fn portable_path(value: &str) -> Cow<'_, str> {
    if absolute(value) {
        let leaf = value
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap();
        if leaf.is_empty() {
            "/".into()
        } else {
            leaf.into()
        }
    } else {
        value.into()
    }
}

fn clean_relative(value: &str) -> String {
    use std::path::Component;
    let mut parts = Vec::new();
    for component in std::path::Path::new(value).components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir if parts.last().is_some_and(|part| *part != "..") => {
                parts.pop();
            }
            component => parts.push(component.as_os_str().to_str().unwrap_or_default()),
        }
    }
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

fn credential(value: &str) -> bool {
    let value = value.to_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api-key",
        "api_key",
        "credential",
        "authorization",
    ]
    .iter()
    .any(|marker| value.contains(marker))
}

fn redact_args<'a>(args: impl Iterator<Item = &'a str>) -> Vec<Cow<'a, str>> {
    let mut redact_next = false;
    args.map(|arg| {
        if std::mem::take(&mut redact_next) {
            "<redacted>".into()
        } else if arg.starts_with('-') && credential(arg) {
            if let Some((flag, _)) = arg.split_once('=') {
                format!("{flag}=<redacted>").into()
            } else {
                redact_next = true;
                arg.into()
            }
        } else {
            portable_path(arg)
        }
    })
    .collect()
}

fn redact_url(value: &str) -> Cow<'_, str> {
    let (main, fragment) = value
        .split_once('#')
        .map_or((value, ""), |(main, fragment)| {
            (main, &value[main.len()..main.len() + fragment.len() + 1])
        });
    let base = main.split_once('?').map_or(main, |(base, _)| base);
    let mut redacted = base.to_owned();
    if let Some(start) = base
        .find("://")
        .map(|index| index + 3)
        .or_else(|| base.starts_with("//").then_some(2))
    {
        let authority = base[start..].split('/').next().unwrap();
        if let Some((userinfo, _)) = authority.rsplit_once('@') {
            redacted.replace_range(
                start..start + userinfo.len(),
                "%3Credacted%3E:%3Credacted%3E",
            );
        }
    }
    if let Some((_, query)) = main.split_once('?') {
        redacted.push('?');
        for (index, entry) in query.split('&').enumerate() {
            if index != 0 {
                redacted.push('&');
            }
            if let Some((key, _)) = entry.split_once('=').filter(|(key, _)| credential(key)) {
                redacted.push_str(key);
                redacted.push_str("=<redacted>");
            } else {
                redacted.push_str(entry);
            }
        }
    }
    redacted.push_str(fragment);
    redacted.into()
}

mod npm;
pub(crate) mod settings;

use super::{
    atomic, base, decode_manifest, document, env, fs, lock::Lock, no_args, quoted, Failure, Handle,
    Invocation, Path, Sha256, Value, MANIFEST,
};
use serde_json::json;
use sha2::Digest;
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf, time::Duration};

pub(super) fn run(
    inv: &Invocation,
    args: &[&str],
    home: &Path,
    root: &Path,
    pm: &mut Handle,
    manifest: Option<String>,
    project: Option<Value>,
    lock: Option<Lock>,
) -> Result<(), Failure> {
    let action = inv.command.name();
    let quiet = inv.global("quiet") == "true";
    if action == "list" {
        no_args(args, 1)?;
        // A folder with no definition still lists the global servers.
        let lock = match lock {
            Some(lock) => lock,
            None if manifest.is_none() => Lock::default(),
            None => return Err(super::package::missing_lock(root).into()),
        };
        let global = crate::launch::global::load(home, &super::selected_workspace(inv)?);
        let project = project.unwrap_or_default();
        let mut merged = entries(home, root, &lock, &project);
        let records_of_global = global.records.clone();
        add_global_entries(&mut merged, home, &lock, global, &project["mcp"]);
        if merged.is_empty() {
            println!("No MCP servers configured.");
        }
        for (name, entry) in merged {
            let server = &entry.server;
            let url = server["url"].as_str();
            let command = server["command"].as_str().unwrap_or_default();
            let command = std::iter::once(command)
                .chain(document::strings(&server["args"]))
                .collect::<Vec<_>>()
                .join(" ");
            let shown = url.unwrap_or(command.trim());
            let disabled = if server["disabled"] == true {
                " (disabled)"
            } else {
                ""
            };
            let digest = definition(server);
            let pin = lock
                .mcp_servers
                .iter()
                .chain(&records_of_global)
                .find(|record| record["name"] == name && record["definition"] == digest);
            let label = match pin {
                Some(record) if record["status"] == "pinned" && present(&record["version"]) => {
                    format!(
                        " (pinned {}@{})",
                        string(record, "package"),
                        string(record, "version")
                    )
                }
                Some(record) => format!(" ({})", string(record, "status")),
                None => " (not locked)".into(),
            };
            println!("  {name}: {shown} [from {}]{disabled}{label}", entry.source);
        }
        return Ok(());
    }
    let name = args.first().ok_or_else(|| {
        if action == "add" {
            "mcp add requires a name"
        } else {
            "mcp remove requires one name"
        }
    })?;
    if action == "remove" && args.len() != 1 {
        return Err("mcp remove requires one name".into());
    }
    let rendered = if action == "add" {
        Some(cli_server(inv, args)?)
    } else {
        None
    };
    let manifest = manifest.ok_or_else(|| {
        format!(
            "read manifest {}: open {}: no such file or directory",
            root.join(MANIFEST).display(),
            root.join(MANIFEST).display()
        )
    })?;
    let path = ["mcp", "servers", name];
    let proposed = if let Some(server) = rendered {
        let text = if project
            .as_ref()
            .is_some_and(|p| p["mcp"]["servers"].get(*name).is_some())
        {
            document::remove(&manifest, &path)?.unwrap_or(manifest)
        } else {
            manifest
        };
        document::set(&text, &path[..2], name, &server, false)?
    } else {
        document::remove(&manifest, &path)?.ok_or_else(|| {
            format!("no MCP server named {name:?} in agentpack.toml [mcp.servers]")
        })?
    };
    atomic(&root.join(MANIFEST), &proposed)?;
    if action == "add" && !quiet {
        println!("Added MCP server {name:?} to agentpack.toml");
    }
    if let Some(mut lock) = lock {
        let project = decode_manifest(pm, &proposed, base(root))?;
        let merged = entries(home, root, &lock, &project);
        lock.mcp_servers = records(
            merged,
            std::mem::take(&mut lock.mcp_servers),
            Pin {
                resolve: action == "add",
                allow_unpinned: inv.flag("allow-unpinned") == "true",
                ..Pin::default()
            },
        )?;
        lock.save(root)?;
        if action == "add" {
            report_unpinned(&lock);
        }
    }
    Ok(())
}

pub(super) fn cli_server(inv: &Invocation, args: &[&str]) -> Result<String, String> {
    if inv.dash.map_or(args.len() > 1, |dash| dash > 1) {
        return Err(format!(
            "unexpected argument {:?}; pass server arguments after --",
            args[1]
        ));
    }
    let command = inv.flag("command");
    let url = inv.flag("url");
    let remote = inv.changed("url");
    let has_command = inv.changed("command");
    if remote == has_command {
        return Err("mcp add requires exactly one of --command or --url".into());
    }
    if remote && url.is_empty() {
        return Err("--url requires a non-empty value".into());
    }
    if has_command && command.is_empty() {
        return Err("--command requires a non-empty value".into());
    }
    if has_command && inv.changed("type") {
        return Err("--type applies to --url servers only".into());
    }
    let pairs = |key, skip_bare: bool| -> Result<BTreeMap<&str, &str>, String> {
        let mut pairs = BTreeMap::new();
        for value in inv.values(key) {
            if let Some((key, val)) = value.split_once('=').filter(|(k, _)| !k.is_empty()) {
                pairs.insert(key, val);
            } else if !skip_bare || value.contains('=') {
                return Err(format!("expected KEY=VALUE, got {value:?}"));
            }
        }
        Ok(pairs)
    };
    let environment = pairs("env", true)?;
    let headers = pairs("header", false)?;
    let string_map = |values: BTreeMap<&str, &str>| {
        format!(
            "{{ {} }}",
            values
                .into_iter()
                .map(|(key, value)| format!("{} = {}", document::key(key), quoted(value)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut fields = Vec::new();
    if remote {
        if args.len() > 1 || !environment.is_empty() {
            return Err("server arguments and --env apply to --command servers only".into());
        }
        let kind = inv.flag("type");
        fields.push(format!(
            "type = {}",
            quoted(if kind.is_empty() { "http" } else { kind })
        ));
        fields.push(format!("url = {}", quoted(url)));
        if !headers.is_empty() {
            fields.push(format!("headers = {}", string_map(headers)));
        }
    } else {
        if !headers.is_empty() {
            return Err("--header applies to --url servers only".into());
        }
        fields.push(format!("command = {}", quoted(command)));
        if args.len() > 1 {
            fields.push(format!(
                "args = {}",
                document::array(args[1..].iter().copied())
            ));
        }
        if !environment.is_empty() {
            fields.push(format!("env = {}", string_map(environment)));
        }
    }
    Ok(format!("{{ {} }}", fields.join(", ")))
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) source: &'static str,
    pub(crate) module: Option<String>,
    pub(crate) server: Value,
}

pub(crate) fn entries(
    home: &Path,
    root: &Path,
    lock: &Lock,
    project: &Value,
) -> BTreeMap<String, Entry> {
    let mut output = BTreeMap::new();
    let mut plugins: Vec<_> = lock
        .packages
        .iter()
        .filter(|p| p.kind == "plugin" && super::package::valid_cache_key(&p.cache_key))
        .collect();
    plugins.sort_by_key(|p| &p.cache_key);
    for plugin in plugins {
        if document::strings(&lock.config["disabledPlugins"])
            .any(|key| key == plugin.cache_key || key == &plugin.cache_key[..16])
        {
            continue;
        }
        let root = home.join("cache").join(&plugin.cache_key);
        plugin_entries(&mut output, &root, &plugin.module);
    }
    merge_project(&mut output, root, &project["mcp"], true, mcp_warning);
    output
}

/// Lists global servers below the project's own, as staging merges them.
fn add_global_entries(
    output: &mut BTreeMap<String, Entry>,
    home: &Path,
    lock: &Lock,
    global: crate::launch::global::Set,
    project_mcp: &Value,
) {
    for (name, server) in global.servers {
        output.entry(name).or_insert(Entry { source: "global", module: None, server });
    }
    for package in global.packages.iter().filter(|package| {
        package.kind == "plugin"
            && super::package::valid_cache_key(&package.cache_key)
            && !lock.packages.iter().any(|own| own.module == package.module)
    }) {
        let mut own = BTreeMap::new();
        plugin_entries(&mut own, &home.join("cache").join(&package.cache_key), &package.module);
        for (name, mut entry) in own {
            entry.source = "global";
            output.entry(name).or_insert(entry);
        }
    }
    apply_enabled(output, project_mcp);
}

pub(crate) fn merge_project(
    output: &mut BTreeMap<String, Entry>,
    root: &Path,
    project_mcp: &Value,
    include_authored: bool,
    mut warn: impl FnMut(&str, &str),
) {
    manifest_entries(output, project_mcp);
    let dot = root.join(".agents/mcp.json");
    if include_authored && dot.is_file() {
        if let Some(value) = read_mcp_json(&dot) {
            merge_file(output, &value, ".agents", None, ".agents/mcp.json", &mut warn);
        } else {
            warn(".agents/mcp.json", "invalid MCP definition");
        }
    }
    apply_enabled(output, project_mcp);
}

pub(crate) fn apply_enabled(output: &mut BTreeMap<String, Entry>, project_mcp: &Value) {
    for (name, enabled) in document::table(&project_mcp["enabled"]) {
        if let (Some(entry), Some(enabled)) = (output.get_mut(name), enabled.as_bool()) {
            entry.server["disabled"] = json!(!enabled);
        }
    }
}

fn read_mcp_json(path: &Path) -> Option<Value> {
    let data = crate::gateway::worker::conversation::cache::small_file(path, 1 << 20).ok()?;
    document::parse_jsonc(&data)
}

pub(crate) fn plugin_entries(output: &mut BTreeMap<String, Entry>, root: &Path, module: &str) -> BTreeSet<PathBuf> {
    let Ok(root) = root.canonicalize() else { return BTreeSet::new() };
    let resolve = |relative: &str| {
        let relative = relative.replace('\\', "/");
        if relative.starts_with('/') || relative.contains(':') || relative.split('/').any(|part| part == "..") {
            return None;
        }
        let path = root.join(relative).canonicalize().ok()?;
        (path.starts_with(&root) && path.is_file()).then_some(path)
    };
    let mut seen = BTreeSet::new();
    let mut definitions = BTreeSet::new();
    let mut merge_file_source = |output: &mut BTreeMap<String, Entry>, path: PathBuf| {
        let label = format!("{module} {}", path.strip_prefix(&root).unwrap().display());
        if seen.insert(path.clone()) {
            match read_mcp_json(&path) {
                Some(value) => merge_file(output, &value, "plugin", Some(module), &label, &mut mcp_warning),
                None => mcp_warning(&label, "invalid MCP definition"),
            }
        }
    };
    for leaf in ["mcp.json", ".mcp.json"] {
        if let Some(path) = resolve(leaf) {
            merge_file_source(output, path);
        }
    }
    for leaf in [
        ".omp-plugin/plugin.json",
        ".codex-plugin/plugin.json",
        ".cursor-plugin/plugin.json",
        ".claude-plugin/plugin.json",
    ] {
        let Some(manifest) = resolve(leaf).and_then(|path| read_mcp_json(&path)) else {
            continue;
        };
        let declared = &manifest["mcpServers"];
        let items = declared
            .as_array()
            .map_or_else(|| std::slice::from_ref(declared), Vec::as_slice);
        for declaration in items.iter().filter_map(Value::as_str) {
            if let Some(path) = resolve(declaration) {
                definitions.insert(path.strip_prefix(&root).unwrap().to_owned());
                if declaration.to_ascii_lowercase().ends_with(".json") {
                    merge_file_source(output, path);
                }
            }
        }
        for item in items.iter().filter(|item| item.is_object()) {
            merge_file(output, item, "plugin", Some(module), &format!("{module} {leaf} mcpServers"), &mut mcp_warning);
        }
    }
    definitions
}

pub(crate) fn authored_entries(output: &mut BTreeMap<String, Entry>, mcp: &Value, mut warn: impl FnMut(&str, &str)) {
    merge_file(output, mcp, ".agents", None, ".agents/mcp.json", &mut warn);
}

pub(crate) fn manifest_entries(output: &mut BTreeMap<String, Entry>, mcp: &Value) {
    for (name, server) in document::table(&mcp["servers"]) {
        output.insert(name.to_owned(), Entry { source: "manifest", module: None, server: server.clone() });
    }
}

fn merge_file(
    entries: &mut BTreeMap<String, Entry>,
    file: &Value,
    source: &'static str,
    module: Option<&str>,
    label: &str,
    warn: &mut impl FnMut(&str, &str),
) {
    let servers = file.get("mcpServers").unwrap_or(file);
    if !servers.is_object() && !servers.is_null() {
        warn(label, "invalid MCP definition");
        return;
    }
    for (name, server) in document::table(servers).filter(|(name, _)| !name.starts_with('$')) {
        if !server.is_object() && !server.is_null() {
            let kind = if server.is_array() { "array" } else if server.is_string() { "string" } else if server.is_boolean() { "bool" } else { "number" };
            warn(label, &format!("invalid server entry: MCP server {name:?}: it is not a server definition (json: cannot unmarshal {kind} into Go value of type mcp.Server)"));
            continue;
        }
        let kinds = [
            ("command", server["command"].as_str()),
            ("url", server["url"].as_str()),
        ];
        if !kinds.iter().any(|(_, val)| val.is_some()) {
            warn(label, &format!("invalid server entry: MCP server {name:?}: it has neither command nor url"));
            continue;
        }
        let oauth = decode_oauth(server);
        let mut server = server.as_object().unwrap().clone();
        let mut dropped = Vec::new();
        server.retain(|key, _| match key.as_str() {
            "type" | "command" | "args" | "env" | "url" | "disabled" | "headers" | "cwd" | "credential" => true,
            "oauth" | "auth" | "scopes" => false,
            _ => {
                dropped.push(key.clone());
                false
            }
        });
        if !dropped.is_empty() {
            dropped.sort_unstable();
            warn(label, &format!("invalid server entry: field(s) {} of MCP server {name:?}, which agentpack does not carry over; the server is staged without them", dropped.join(", ")));
        }
        if let Some(oauth) = oauth {
            server.insert("oauth".into(), oauth);
        }
        entries.insert(
            name.into(),
            Entry {
                source,
                module: module.map(str::to_owned),
                server: Value::Object(server),
            },
        );
    }
}

pub(crate) fn mcp_warning(label: &str, message: &str) {
    eprintln!("warning: {label}: {message}");
}

fn decode_oauth(server: &Value) -> Option<Value> {
    let scopes = |value: &Value| match value {
        Value::String(text) => text.split_whitespace().map(|text| Value::String(text.into())).collect(),
        Value::Array(values) => values.iter().filter(|value| value.is_string()).cloned().collect(),
        _ => Vec::new(),
    };
    let mut oauth = serde_json::Map::new();
    for field in ["oauth", "auth"] {
        for (key, value) in document::table(&server[field]) {
            let key = key.to_ascii_lowercase().replace('_', "");
            let (field, value) = match key.as_str() {
                "clientid" => ("client_id", json!(value.as_str().unwrap_or_default())),
                "clientsecret" => ("client_secret", json!(value.as_str().unwrap_or_default())),
                "callbackport" => ("callback_port", json!(value.as_f64().unwrap_or_default() as i64)),
                "scope" | "scopes" => ("scopes", Value::Array(scopes(value))),
                "authservermetadataurl" | "metadataurl" => ("metadata_url", json!(value.as_str().unwrap_or_default())),
                _ => continue,
            };
            oauth.insert(field.into(), value);
        }
    }
    let top = scopes(&server["scopes"]);
    if !top.is_empty() {
        oauth.insert("scopes".into(), Value::Array(top));
    }
    (!oauth.is_empty()).then_some(Value::Object(oauth))
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
fn present(value: &Value) -> bool {
    value.as_str().is_some_and(|str| !str.is_empty())
}

pub(crate) fn definition(server: &Value) -> String {
    let mut hash = Sha256::new();
    for field in ["type", "command", "url"] {
        if let Some(value) = server[field].as_str() {
            hash.update(b"=");
            hash.update(value);
        }
        hash.update([0]);
    }
    for arg in document::strings(&server["args"]) {
        hash.update(arg);
        hash.update([0]);
    }
    if let Some(cwd) = server["cwd"].as_str() {
        hash.update(b"cwd=");
        hash.update(cwd);
        hash.update([0]);
    }
    format!("sha256:{}", super::hex(&hash.finalize()))
}

#[derive(Default)]
pub(super) struct Pin {
    pub resolve: bool,
    pub allow_unpinned: bool,
    pub refresh: bool,
    pub soft: bool,
}

pub(super) fn records(
    entries: BTreeMap<String, Entry>,
    previous: Vec<Value>,
    flags: Pin,
) -> Result<Vec<Value>, String> {
    let mut result = Vec::new();
    for (name, entry) in entries {
        let mut record = describe(&name, &entry);
        let npm = record["launcher"] == "npm" && record.get("status").is_none();
        let requested = string(&record, "requested");
        let (_, spec) = split_npm(requested).unwrap_or_default();
        let kept = previous
            .iter()
            .find(|old| old["name"] == name && old["definition"] == record["definition"]);
        if let Some(kept) = kept.filter(|old| {
            !npm || !flags.resolve
                || old["status"] == "pinned" && (!flags.refresh || old["version"] == spec)
        }) {
            record = kept.clone();
            record["source"] = json!(entry.source);
            if flags.resolve {
                npm::lock_tree(&mut record, &entry.server);
            }
            result.push(record);
            continue;
        }
        if !flags.resolve {
            continue;
        }
        if npm {
            let registry = npm_registry(&entry.server);
            let package = string(&record, "package");
            let requested = string(&record, "requested").to_owned();
            match resolve_npm(&registry, package, spec) {
                Ok((version, integrity)) => {
                    if let Some(kept) = kept.filter(|old| old["status"] == "pinned" && old["version"] == version && old["integrity"] != integrity) {
                        return Err(format!("MCP server {name:?}: registry {registry} now reports integrity {integrity} for {package}@{version}, but pack.lock recorded {}; nothing was written", string(kept, "integrity")));
                    }
                    record["status"] = json!("pinned");
                    record["version"] = json!(version);
                    record["integrity"] = json!(integrity);
                }
                Err(error) if kept.is_some_and(|old| old["status"] == "pinned" || old["allowUnpinned"] == true) => {
                    eprintln!("warning: MCP server {name:?}: kept its existing pack.lock record ({error})");
                    record = kept.unwrap().clone();
                    record["source"] = json!(entry.source);
                    result.push(record);
                    continue;
                }
                Err(error) if flags.allow_unpinned => {
                    eprintln!("warning: MCP server {name:?} recorded as unpinned ({error})");
                    record["status"] = json!("unpinned");
                    record["allowUnpinned"] = json!(true);
                    record["reason"] = json!("the registry could not be asked at lock time");
                }
                Err(error) if flags.soft => {
                    eprintln!("warning: MCP server {name:?} (npm package {requested}) could not be pinned and has no record in pack.lock: {error}; it runs as written until \x60agentpack lock\x60 reaches the registry");
                    continue;
                }
                Err(error) => return Err(format!("cannot pin MCP server {name:?} (npm package {requested}): {error}; nothing was written to pack.lock; retry when the registry is reachable, or run \x60agentpack lock --allow-unpinned-mcp\x60 to record this server as unpinned")),
            }
            record["registry"] = json!(registry);
        }
        npm::lock_tree(&mut record, &entry.server);
        result.push(record);
    }
    Ok(result)
}

pub(super) fn report_unpinned(lock: &Lock) {
    let names = lock
        .mcp_servers
        .iter()
        .filter(|server| server["status"] == "unpinned")
        .map(|server| string(server, "name"))
        .collect::<Vec<_>>();
    if !names.is_empty() {
        eprintln!("warning: MCP server(s) {} are recorded as unpinned in pack.lock: what they run can change between launches", names.join(", "));
    }
}

pub(crate) fn describe(name: &str, entry: &Entry) -> Value {
    let server = &entry.server;
    let mut record =
        json!({"name": name, "source": entry.source, "definition": definition(server)});
    if let Some(url) = server["url"].as_str() {
        record["launcher"] = json!("remote");
        record["status"] = json!("unpinnable");
        record["reason"] = json!("remote server: the host decides what runs");
        if let Ok(url) = url::Url::parse(url) {
            let host = url.host_str().unwrap_or_default();
            record["host"] = json!(url
                .port()
                .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")));
        }
        return record;
    }
    let Some(command) = server["command"].as_str() else {
        record["launcher"] = json!("command");
        record["status"] = json!("unpinnable");
        record["reason"] = json!("no command or url");
        return record;
    };
    let program = program_name(command);
    let program = program.as_str();
    let args: Vec<_> = document::strings(&server["args"]).collect();
    if let Some(package) = npm_argument(program, &args) {
        record["launcher"] = json!("npm");
        let reason = match package {
            None => "could not find the package argument",
            Some(index) => {
                let arg = args[index];
                record["requested"] = json!(arg);
                if let Some((package, spec)) = split_npm(arg) {
                    record["package"] = json!(package);
                    if semver::Version::parse(spec).is_ok()
                        || regex_lite::Regex::new(r"^[A-Za-z][A-Za-z0-9._-]*$")
                            .unwrap()
                            .is_match(spec)
                    {
                        return record;
                    }
                    "version ranges are not resolved; use an exact version or a dist-tag"
                } else {
                    "not an npm registry package spec"
                }
            }
        };
        record["status"] = json!("unpinned");
        record["reason"] = json!(reason);
        return record;
    }
    if let Some(requested) = pypi_argument(program, &args) {
        record["launcher"] = json!("pypi");
        record["requested"] = json!(requested);
        record["status"] = json!("unpinned");
        record["reason"] = json!("PyPI version and hash resolution is not implemented");
        let pattern = regex_lite::Regex::new(
            r"^([A-Za-z0-9][A-Za-z0-9._-]*)(\[[^\]]*\])?(==([A-Za-z0-9][A-Za-z0-9.!+_-]*))?$",
        )
        .unwrap();
        if let Some(fields) = pattern.captures(requested) {
            record["package"] = json!(&fields[1]);
            if let Some(version) = fields.get(4) {
                record["version"] = json!(version.as_str());
            }
        }
        return record;
    }
    if matches!(program, "docker" | "podman") {
        record["launcher"] = json!("docker");
        record["status"] = json!("unpinned");
        record["reason"] = json!("image digest resolution is not implemented");
        if let Some(image) = docker_image(&args) {
            record["requested"] = json!(image);
            if let Some((repository, digest)) = image
                .split_once('@')
                .filter(|(_, hash)| hash.starts_with("sha256:"))
            {
                record["package"] = json!(repository);
                record["integrity"] = json!(digest);
                record["status"] = json!("pinned");
                record["reason"] = Value::Null;
            }
        }
        return record;
    }
    record["launcher"] = json!("command");
    record["status"] = json!("unpinnable");
    record["command"] = json!(command);
    record["reason"] = json!("local command: agentpack does not manage what it runs");
    record
}

pub(crate) fn program_name(command: &str) -> String {
    let mut name = command
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    for suffix in [".cmd", ".exe", ".bat"] {
        if name.ends_with(suffix) {
            name.truncate(name.len() - suffix.len());
        }
    }
    name
}

fn npm_argument(program: &str, args: &[&str]) -> Option<Option<usize>> {
    let positional = |args: &[&str]| -> Option<usize> {
        let i = args
            .iter()
            .position(|arg| *arg == "--" || !arg.starts_with('-'))?;
        if args[i] == "--" {
            (i + 1 < args.len()).then_some(i + 1)
        } else {
            Some(i)
        }
    };
    let start = match program {
        "npx" | "bunx" => 0,
        "pnpm" | "yarn" | "bun" => {
            let index = positional(args)?;
            if args[index] != "dlx" && !(program == "bun" && args[index] == "x") {
                return None;
            }
            index + 1
        }
        _ => return None,
    };
    let args = &args[start..];
    if args.iter().take_while(|arg| **arg != "--").any(|arg| {
        matches!(*arg, "-p" | "-c" | "--call" | "--package") || arg.starts_with("--package=")
    }) {
        return Some(None);
    }
    Some(positional(args).map(|i| start + i))
}

pub(crate) fn pinned_argument<'a>(
    name: &str,
    server: &Value,
    records: &'a [Value],
) -> Option<(usize, String, &'a Value)> {
    // A global record may share a name with a stale project one; the definition decides.
    let digest = definition(server);
    let record = records.iter().find(|record| record["name"] == name && record["definition"] == digest)?;
    if record["status"] != "pinned" || record["launcher"] != "npm" {
        return None;
    }
    let command = server["command"].as_str()?;
    let args: Vec<_> = server["args"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<_>>()?;
    let index = npm_argument(&program_name(command), &args)??;
    (record["requested"] == args[index]).then(|| {
        (
            index,
            format!("{}@{}", string(record, "package"), string(record, "version")),
            record,
        )
    })
}

fn split_npm(value: &str) -> Option<(&str, &str)> {
    let (name, spec) = value
        .rsplit_once('@')
        .filter(|(name, _)| !name.is_empty())
        .unwrap_or((value, "latest"));
    let pattern =
        regex_lite::Regex::new(r"^(@[a-z0-9~-][a-z0-9._~-]*/)?[a-z0-9~-][a-z0-9._~-]*$").unwrap();
    (!spec.is_empty() && pattern.is_match(name)).then_some((name, spec))
}

fn pypi_argument<'a>(program: &str, args: &'a [&str]) -> Option<&'a str> {
    let remaining = match program {
        "uvx" => args,
        "uv" => args.strip_prefix(&["tool", "run"][..])?,
        "pipx" => args.strip_prefix(&["run"][..])?,
        _ => return None,
    };
    for (i, arg) in remaining.iter().enumerate() {
        if matches!(*arg, "--from" | "--spec") {
            return Some(remaining.get(i + 1).copied().unwrap_or_default());
        }
        if let Some(value) = arg.strip_prefix("--from=") {
            return Some(value);
        }
    }
    Some(
        remaining
            .first()
            .copied()
            .filter(|arg| !arg.starts_with('-'))
            .unwrap_or_default(),
    )
}

fn docker_image<'a>(args: &'a [&str]) -> Option<&'a str> {
    let mut args = args.strip_prefix(&["run"][..])?.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "-e" | "--env" | "--env-file" | "-v" | "--volume" | "--mount" | "-p" | "--publish"
            | "--name" | "--network" | "--net" | "-w" | "--workdir" | "--entrypoint" | "-u"
            | "--user" | "-l" | "--label" | "--platform" | "--pull" | "-m" | "--memory"
            | "--cpus" | "-h" | "--hostname" | "--add-host" => {
                args.next();
            }
            "-i" | "-t" | "-it" | "-ti" | "-d" | "--rm" | "--init" | "--interactive" | "--tty"
            | "--detach" | "--read-only" | "--privileged" => {}
            _ if !arg.starts_with('-') => return Some(arg),
            _ if arg.contains('=') => {}
            _ => return None,
        }
    }
    None
}

fn npm_registry(server: &Value) -> String {
    let keys = ["npm_config_registry", "NPM_CONFIG_REGISTRY"];
    let provided = keys
        .iter()
        .map(|key| string(&server["env"], key).to_owned());
    provided
        .chain(keys.iter().filter_map(|key| env::var(key).ok()))
        .find(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "https://registry.npmjs.org".into())
        .trim()
        .trim_end_matches('/')
        .to_owned()
}

fn resolve_npm(registry: &str, name: &str, spec: &str) -> Result<(String, String), String> {
    let spec =
        percent_encoding::utf8_percent_encode(spec, percent_encoding::NON_ALPHANUMERIC).to_string();
    let endpoint = format!("{registry}/{}/{}", name.replace('/', "%2F"), spec);
    let agent = crate::launch::native_http_agent(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .build(),
    );
    let mut response = agent
        .get(endpoint)
        .header("Accept", "application/json")
        .call()
        .map_err(|_| format!("registry {registry} is unreachable"))?;
    let status = response.status();
    if status == 404 {
        return Err(format!("registry {registry} has no {name}@{spec}"));
    }
    if status != 200 {
        return Err(format!("registry {registry} answered {status}"));
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(16 << 20)
        .read_to_vec()
        .map_err(|_| format!("registry {registry} sent an unreadable answer for {name}@{spec}"))?;
    let data: Value = serde_json::from_slice(&bytes)
        .map_err(|_| format!("registry {registry} sent an unreadable answer for {name}@{spec}"))?;
    let version = string(&data, "version");
    if semver::Version::parse(version).is_err() {
        return Err(format!(
            "registry {registry} sent no exact version for {name}@{spec}"
        ));
    }
    let mut integrity = string(&data["dist"], "integrity").to_owned();
    if integrity.is_empty() {
        use base64::Engine;
        let shasum = string(&data["dist"], "shasum");
        if shasum.len() == 40 && shasum.bytes().all(|b| b.is_ascii_hexdigit()) {
            let bytes: Vec<_> = (0..shasum.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&shasum[i..i + 2], 16).unwrap())
                .collect();
            integrity = format!(
                "sha1-{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            );
        }
    }
    if integrity.is_empty() {
        return Err(format!(
            "registry {registry} sent no integrity for {name}@{version}"
        ));
    }
    Ok((version.into(), integrity))
}

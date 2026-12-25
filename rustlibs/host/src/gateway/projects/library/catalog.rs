use super::*;
use crate::cli::definition::github::{Client, Source};
use std::{
    sync::{atomic::AtomicUsize, Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

const MARKETPLACE: &str = "claude-plugins-official";
const MCP: &str = "MCP Registry";
const TTL: Duration = Duration::from_secs(86400);
const MARKETPLACE_FILE: &str = ".claude-plugin/marketplace.json";
const MCP_REGISTRY: &str = "https://registry.modelcontextprotocol.io/v0/servers";
static LOOKUPS: LazyLock<Arc<AtomicUsize>> = LazyLock::new(Default::default);

pub(in crate::gateway) fn catalog(g: &mut Gateway, request: Request, call: &Call) {
    let Some(slot) = worker_conversation::DispatchSlot::take(&LOOKUPS, 8) else {
        return call.finish(request, Err((503, "Too many active Library catalog lookups")));
    };
    let query = call.arg("q").unwrap_or_default().trim().to_owned();
    let home = g.archive.home.to_owned();
    let mut items = Vec::new();
    let mut sources = Vec::new();
    if account(g.db, call).is_ok_and(|actor| actor.owner) {
        match super::saved::heads(g.db) {
            Ok(heads) => {
                let folded = query.to_lowercase();
                for (offer, _) in heads {
                    if folded.is_empty()
                        || offer.name.contains(&folded)
                        || offer.module.contains(&folded)
                    {
                        items.push(json!({"library_id":offer.id,"revision":offer.revision,"commit":offer.commit,"kind":"plugin","name":offer.name,"source":"Library","spec":offer.module}));
                    }
                }
                sources.push(json!({"name":"Library","count":items.len()}));
            }
            Err(_) => g.logs.hook.fail_msg("list Library package offers"),
        }
    }
    let logs = g.logs.hook.logs();
    let parent = trace_parent(g);
    let spawned = std::thread::Builder::new()
        .name("library-catalog".into())
        .spawn(move || {
            let _slot = slot;
            let (plugins, servers) = std::thread::scope(|scope| {
                let get_plugins = scope.spawn(|| {
                    let source = Source::from_spec("anthropics/claude-plugins-official")
                        .map_err(|_| "Invalid marketplace coordinates")?;
                    let bytes = Client::with_timeout(&home, Duration::from_secs(20))
                        .repo_file(&source, MARKETPLACE_FILE, TTL)
                        .map_err(|_| "Could not read the official marketplace")?;
                    plugins(&bytes)
                });
                let servers = registry(&query);
                let plugins = get_plugins
                    .join()
                    .unwrap_or(Err("Could not read the official marketplace"));
                (plugins, servers)
            });
            for (name, source) in [(MARKETPLACE, plugins.map_err(str::to_owned)), (MCP, servers)] {
                match source {
                    Ok(entries) => {
                        sources.push(json!({"name":name,"count":entries.len()}));
                        items.extend(entries);
                    }
                    Err(message) => {
                        let mut event = crate::state::obs::Event::new(
                            &logs.node,
                            "gateway",
                            "background",
                            "gateway.library_catalog",
                            &parent,
                        );
                        event.fail(&message);
                        logs.record(event);
                        sources.push(json!({"name":name,"count":0,"error":message}));
                    }
                }
            }
            let response = super::super::json(json!({"items":items,"sources":sources}))
                .unwrap_or_else(|(status, msg)| error(status, msg));
            crate::gateway::http::respond(request, response);
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("start Library catalog lookup");
    }
}

pub(in crate::gateway) fn latest(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize, Default)]
    #[serde(default, deny_unknown_fields)]
    struct Input {
        owner: String,
        repo: String,
        path: String,
        pins: Vec<String>,
    }
    let Input {owner, repo, path, pins} = match read(&mut request) {
        Ok(input) => input,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    use crate::cli::definition::github::valid_repo_part;
    if !valid_repo_part(&owner) || !valid_repo_part(&repo) {
        return call.finish(request, Err(UNAVAILABLE));
    }
    let Some(slot) = worker_conversation::DispatchSlot::take(&LOOKUPS, 8) else {
        return call.finish(request, Err((503, "Too many active Library catalog lookups")));
    };
    let home = g.archive.home.to_owned();
    let trace = Arc::clone(&g.logs.hook.current.borrow());
    let finish = call.responder();
    if std::thread::Builder::new().name("library-latest".into()).spawn(move || {
        let _slot = slot;
        let reply = Source::from_spec(&format!("{owner}/{repo}")).and_then(|mut source| {
            source.path = path;
            Client::with_timeout(&home, Duration::from_secs(10)).latest(&source, &pins)
        }).map_err(|_| UNAVAILABLE).and_then(super::super::json);
        if reply.is_err() { trace.lock().unwrap().fail("Could not look up the latest Library package version"); }
        finish(request, reply);
    }).is_err() {
        g.logs.hook.fail_msg("Could not start Library version lookup");
    }
}

fn plugins(data: &[u8]) -> Result<Vec<Value>, &'static str> {
    let data: Value =
        serde_json::from_slice(data).map_err(|_| "Invalid official marketplace document")?;
    let mut items = Vec::new();
    for plugin in data["plugins"].as_array().into_iter().flatten() {
        let name = string(plugin, "name");
        if name.is_empty() {
            continue;
        }
        let Some(spec) = marketplace_spec(&plugin["source"]) else {
            continue;
        };
        let mut item = json!({"kind":"plugin","name":name,"source":MARKETPLACE,"spec":spec});
        extras(
            &mut item,
            ["description", "publisher", "url"],
            [
                string(plugin, "description"),
                string(&plugin["author"], "name"),
                string(plugin, "homepage"),
            ],
        );
        items.push(item);
    }
    Ok(items)
}

fn marketplace_spec(source: &Value) -> Option<String> {
    if let Some(local) = source.as_str() {
        let path = clean_path(local.trim_start_matches("./"))?;
        return (!path.is_empty()).then(|| format!("github.com/anthropics/{MARKETPLACE}/{path}"));
    }
    let remote = string(source, "url");
    let repo = if remote.is_empty() {
        string(source, "repo").into()
    } else {
        let url = url::Url::parse(remote).ok()?;
        if url.host_str() != Some("github.com") {
            return None;
        }
        url.path()
            .trim_matches('/')
            .trim_end_matches(".git")
            .to_owned()
    };
    if repo.split('/').count() != 2 {
        return None;
    }
    let path = clean_path(string(source, "path").trim_matches('/'))?;
    let mut spec = format!("github.com/{repo}");
    if !path.is_empty() {
        spec.extend(["/", &path]);
    }
    let reference = preferred(string(source, "sha"), string(source, "ref"));
    if !reference.is_empty() {
        spec.extend(["@", reference]);
    }
    Source::from_spec(&spec).ok()?;
    Some(spec)
}

fn clean_path(path: &str) -> Option<String> {
    if path.starts_with('/') || path.contains(['\\', '\0']) {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn registry(search: &str) -> Result<Vec<Value>, String> {
    // The registry refuses a shorter search.
    if (1..3).contains(&search.chars().count()) {
        return Ok(Vec::new());
    }
    static CACHE: LazyLock<Mutex<BTreeMap<String, (Instant, Vec<Value>)>>> =
        LazyLock::new(|| Mutex::new(BTreeMap::new()));
    let cached = CACHE.lock().unwrap().get(search).cloned();
    if let Some((_, values)) = cached.as_ref().filter(|(stamp, _)| stamp.elapsed() < TTL) {
        return Ok(values.clone());
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut url = url::Url::parse(MCP_REGISTRY).unwrap();
    url.query_pairs_mut()
        .append_pair("limit", "100")
        .append_pair("version", "latest");
    if !search.is_empty() {
        url.query_pairs_mut().append_pair("search", search);
    }
    let base = url.clone();
    let mut items = Vec::new();
    for page in 0..if search.is_empty() { 10 } else { 1 } {
        let timeout = deadline.saturating_duration_since(Instant::now());
        let result = registry_page(&url, timeout);
        let data = match result {
            Ok(data) => data,
            Err(_) if page > 0 => break,
            Err(message) => return cached.map(|(_, values)| values).ok_or(message),
        };
        for entry in data["servers"].as_array().into_iter().flatten() {
            if let Some(item) = server(&entry["server"]) {
                items.push(item);
            }
        }
        let cursor = string(&data["metadata"], "nextCursor");
        if cursor.is_empty() {
            break;
        }
        url = base.clone();
        url.query_pairs_mut().append_pair("cursor", cursor);
    }
    let mut cache = CACHE.lock().unwrap();
    if cache.len() >= 64 {
        cache.clear();
    }
    cache.insert(search.to_owned(), (Instant::now(), items.clone()));
    Ok(items)
}

fn registry_page(url: &url::Url, timeout: Duration) -> Result<Value, String> {
    const FAILED: &str = "MCP Registry: Could not read MCP Registry";
    if timeout.is_zero() {
        return Err(FAILED.into());
    }
    let client = crate::cli::definition::github::https_client(timeout);
    let mut response = client
        .get(url.as_str())
        .header("Accept", "application/json")
        .call()
        .map_err(|_| FAILED)?;
    if response.status() != 200 {
        return Err(format!("MCP Registry: {}", response.status()));
    }
    let data = response
        .body_mut()
        .with_config()
        .limit(8 << 20)
        .read_to_vec()
        .map_err(|_| FAILED)?;
    serde_json::from_slice(&data).map_err(|_| FAILED.into())
}

fn server(server: &Value) -> Option<Value> {
    let name = string(server, "name");
    let short = name.rsplit('/').next().filter(|name| !name.is_empty())?;
    let publisher = name.split('/').next().unwrap_or_default();
    let mut command = vec!["agentpack", "mcp", "add", short];
    let installed = server["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|package| {
            let id = string(package, "identifier");
            if id.is_empty() || string(&package["transport"], "type") != "stdio" {
                return None;
            }
            match string(package, "registryType") {
                "npm" => Some(("npx", vec!["-y", id])),
                "pypi" => Some(("uvx", vec![id])),
                _ => None,
            }
        });
    let input = if let Some((launcher, args)) = installed {
        command.extend(["--command", launcher, "--"]);
        command.extend(&args);
        json!({"name":short,"command":launcher,"args":args})
    } else {
        let (kind, url) = server["remotes"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|remote| {
                let url = string(remote, "url");
                if url.is_empty() || url.contains('{') {
                    return None;
                }
                match string(remote, "type") {
                    "streamable-http" => Some(("http", url)),
                    "sse" => Some(("sse", url)),
                    _ => None,
                }
            })?;
        command.extend(["--url", url, "--type", kind]);
        json!({"name":short,"url":url,"type":kind})
    };
    let mut item = json!({"kind":"mcp","name":short,"source":MCP,"command":command.into_iter().map(shell_word).collect::<Vec<_>>().join(" "),"server":input});
    extras(
        &mut item,
        ["description", "publisher", "url"],
        [
            string(server, "description"),
            publisher,
            preferred(
                string(server, "websiteUrl"),
                string(&server["repository"], "url"),
            ),
        ],
    );
    Some(item)
}

fn extras<const N: usize>(item: &mut Value, fields: [&str; N], values: [&str; N]) {
    for (field, value) in fields.into_iter().zip(values) {
        if !value.is_empty() {
            item[field] = value.into();
        }
    }
}

fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn preferred<'a>(first: &'a str, fallback: &'a str) -> &'a str {
    if first.is_empty() { fallback } else { first }
}

fn shell_word(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@/._:+-".contains(&b))
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

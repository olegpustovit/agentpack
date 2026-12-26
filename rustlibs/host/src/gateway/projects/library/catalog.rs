use super::*;
use crate::cli::definition::github::{Client, Source};
use crate::state::obs::{runtime::Runtime, Event};
use std::{
    sync::{atomic::AtomicUsize, mpsc, LazyLock, Mutex},
    time::{Duration, Instant},
};

const MARKETPLACE: &str = "claude-plugins-official";
const MCP: &str = "MCP Registry";
const TTL: Duration = Duration::from_secs(86400);
const MARKETPLACE_FILE: &str = ".claude-plugin/marketplace.json";
const MCP_REGISTRY: &str = "https://registry.modelcontextprotocol.io/v0/servers";
const CATALOG_FILE: &str = "cache/catalog.json";
const CATALOG_BYTES: u64 = 8 << 20;
/// shortcut: the first 1,000 servers, because the whole registry takes minutes to read. Live search finds the rest.
const CATALOG_PAGES: usize = 10;
const RETRY: Duration = Duration::from_secs(15 * 60);
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(20);
static LOOKUPS: LazyLock<Arc<AtomicUsize>> = LazyLock::new(Default::default);

/// Only the refresh thread asks the registry for the list; requests read what it saved.
#[derive(Default)]
pub(in crate::gateway) struct PackageCatalog(Mutex<Option<Arc<[Value]>>>);

impl PackageCatalog {
    fn saved(&self, path: &Path) -> Option<Arc<[Value]>> {
        let mut current = self.0.lock().unwrap();
        if current.is_none() {
            *current = load_saved(path);
        }
        current.clone()
    }

    fn refresh(
        &self,
        path: &Path,
        fetch: impl FnOnce() -> Result<Vec<Value>, String>,
    ) -> Result<(), String> {
        if !fresh_for(path).is_zero() && self.saved(path).is_some() {
            return Ok(());
        }
        let raw = fetch()?;
        let items = parse_servers(&raw);
        if items.is_empty() {
            return Err("MCP Registry returned no installable servers".into());
        }
        let bytes = serde_json::to_vec(&raw).map_err(|_| "Could not encode saved MCP catalog")?;
        if bytes.len() as u64 > CATALOG_BYTES {
            return Err("Saved MCP catalog exceeds size limit".into());
        }
        crate::gateway::credentials::harnesses::atomic_write_private(path, &bytes)
            .map_err(|_| "Could not write saved MCP catalog")?;
        *self.0.lock().unwrap() = Some(items.into());
        Ok(())
    }
}

pub(in crate::gateway) fn spawn_catalog_refresh(g: &Gateway) -> Option<mpsc::Sender<()>> {
    g.lifecycle?;
    if std::env::var("AGENTPACK_ACTIVE_PROBES").as_deref() == Ok("0") {
        return None;
    }
    let (until_exit, stopped) = mpsc::channel();
    let catalog = Arc::clone(&g.package_catalog);
    let path = g.archive.home.join(CATALOG_FILE);
    let logs = g.logs.hook.logs();
    match std::thread::Builder::new().name("library-catalog-refresh".into()).spawn(move || {
        loop {
            let wait = match catalog.refresh(&path, || fetch_registry("")) {
                Ok(()) => fresh_for(&path),
                Err(message) => {
                    record_failure(&logs, "", &message);
                    RETRY
                }
            };
            let wait = if wait.is_zero() { RETRY } else { wait };
            if stopped.recv_timeout(wait) != Err(mpsc::RecvTimeoutError::Timeout) {
                break;
            }
        }
    }) {
        Ok(_) => Some(until_exit),
        Err(_) => {
            g.logs.hook.fail_msg("Could not start Library catalog refresh");
            None
        }
    }
}

fn fresh_for(path: &Path) -> Duration {
    path.symlink_metadata().and_then(|info| info.modified()).ok()
        .and_then(|stamp| stamp.elapsed().ok())
        .map_or(Duration::ZERO, |age| TTL.saturating_sub(age))
}

fn load_saved(path: &Path) -> Option<Arc<[Value]>> {
    let bytes = super::super::checkout::metadata(path, CATALOG_BYTES).ok()?;
    let items = parse_servers(&serde_json::from_slice::<Vec<Value>>(&bytes).ok()?);
    (!items.is_empty()).then(|| items.into())
}

fn parse_servers(raw: &[Value]) -> Vec<Value> {
    raw.iter().filter_map(|entry| server(&entry["server"])).collect()
}

pub(in crate::gateway) fn catalog(g: &mut Gateway, request: Request, call: &Call) {
    let Some(slot) = worker_conversation::DispatchSlot::take(&LOOKUPS, 8) else {
        return call.finish(request, Err((503, "Too many active Library catalog lookups")));
    };
    let query = call.arg("q").unwrap_or_default().trim().to_owned();
    let live = call.arg("live") == Some("1");
    let home = g.archive.home.to_owned();
    let saved = Arc::clone(&g.package_catalog);
    let mut items = Vec::new();
    let mut sources = Vec::new();
    if !live && account(g.db, call).is_ok_and(|actor| actor.owner) {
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
    let finish = call.responder();
    let spawned = std::thread::Builder::new()
        .name("library-catalog".into())
        .spawn(move || {
            let _slot = slot;
            let (plugins, servers) = std::thread::scope(|scope| {
                let plugins = (!live).then(|| scope.spawn(|| marketplace(&home)));
                let servers = if !live && query.is_empty() {
                    saved.saved(&home.join(CATALOG_FILE))
                        .map(|entries| entries.to_vec())
                        .ok_or_else(|| "The MCP server list is not ready yet".to_owned())
                } else if query.chars().count() >= 3 {
                    fetch_registry(&query).map(|raw| parse_servers(&raw))
                } else {
                    Ok(Vec::new())
                };
                let plugins = plugins.map(|thread| thread.join()
                    .unwrap_or(Err("Could not read the official marketplace"))
                    .map_err(str::to_owned));
                (plugins, servers)
            });
            for (name, source) in plugins.into_iter().map(|source| (MARKETPLACE, source)).chain([(MCP, servers)]) {
                match source {
                    Ok(entries) => {
                        sources.push(json!({"name":name,"count":entries.len()}));
                        items.extend(entries);
                    }
                    Err(message) => {
                        record_failure(&logs, &parent, &message);
                        sources.push(json!({"name":name,"count":0,"error":message}));
                    }
                }
            }
            finish(request, super::super::json(json!({"items":items,"sources":sources})));
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("start Library catalog lookup");
    }
}

fn record_failure(logs: &Runtime, parent: &str, message: &str) {
    let mut event = Event::new(&logs.node, "gateway", "background", "gateway.library_catalog", parent);
    event.fail(message);
    logs.record(event);
}

fn marketplace(home: &Path) -> Result<Vec<Value>, &'static str> {
    let source = Source::from_spec("anthropics/claude-plugins-official")
        .map_err(|_| "Invalid marketplace coordinates")?;
    let bytes = Client::with_timeout(home, Duration::from_secs(20))
        .repo_file(&source, MARKETPLACE_FILE, TTL)
        .map_err(|_| "Could not read the official marketplace")?;
    plugins(&bytes)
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

fn registry(
    search: &str,
    mut fetch: impl FnMut(&url::Url, Duration) -> Result<Vec<u8>, String>,
) -> Result<Vec<Value>, String> {
    let deadline = Instant::now() + REGISTRY_TIMEOUT;
    let mut url = url::Url::parse(MCP_REGISTRY).unwrap();
    url.query_pairs_mut()
        .append_pair("limit", "100")
        .append_pair("version", "latest");
    if !search.is_empty() {
        url.query_pairs_mut().append_pair("search", search);
    }
    let base = url.clone();
    let mut entries = Vec::new();
    let mut remaining = CATALOG_BYTES;
    for _ in 0..CATALOG_PAGES {
        let bytes = fetch(&url, deadline.saturating_duration_since(Instant::now()))?;
        remaining = remaining.checked_sub(bytes.len() as u64).ok_or("MCP Registry catalog exceeds size limit")?;
        let mut data: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid MCP Registry page")?;
        let entries_on_page = data["servers"].as_array_mut().ok_or("Missing MCP Registry servers")?;
        entries.append(entries_on_page);
        if !search.is_empty() {
            break;
        }
        let cursor = match data["metadata"].get("nextCursor") {
            None | Some(Value::Null) => break,
            Some(Value::String(cursor)) if cursor.is_empty() => break,
            Some(Value::String(cursor)) => cursor,
            _ => return Err("Invalid MCP Registry cursor".into()),
        };
        let mut next = base.clone();
        next.query_pairs_mut().append_pair("cursor", cursor);
        if next == url {
            return Err("MCP Registry repeated the page cursor".into());
        }
        url = next;
    }
    Ok(entries)
}

fn fetch_registry(search: &str) -> Result<Vec<Value>, String> {
    let client = crate::cli::definition::github::https_client(REGISTRY_TIMEOUT);
    registry(search, |url, timeout| registry_page(&client, url, timeout))
}

fn registry_page(client: &ureq::Agent, url: &url::Url, timeout: Duration) -> Result<Vec<u8>, String> {
    const FAILED: &str = "MCP Registry: Could not read MCP Registry";
    if timeout.is_zero() {
        return Err(FAILED.into());
    }
    let mut response = client
        .get(url.as_str())
        .header("Accept", "application/json")
        .config()
        .timeout_global(Some(timeout))
        .build()
        .call()
        .map_err(|_| FAILED)?;
    if response.status() != 200 {
        return Err(format!("MCP Registry: {}", response.status()));
    }
    response
        .body_mut()
        .with_config()
        .limit(8 << 20)
        .read_to_vec()
        .map_err(|_| FAILED.into())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Value {
        json!({"server":{"name":name,"remotes":[{"type":"streamable-http","url":"https://example.invalid/mcp"}]}})
    }

    #[test]
    fn catalog_failed_refresh_keeps_the_previous_list() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(CATALOG_FILE);
        let catalog = PackageCatalog::default();
        catalog.refresh(&file, || Ok(vec![entry("test/old")])).unwrap();
        let old = catalog.saved(&file).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let mtime = std::time::SystemTime::now() - TTL - Duration::from_secs(60);
        std::fs::File::open(&file).unwrap().set_modified(mtime).unwrap();

        for second in [Err("MCP Registry: 503".into()), Ok(b"{\"metadata\":{}}".to_vec())] {
            let mut fetch = |url: &url::Url, _| {
                if url.query_pairs().any(|(key, value)| key == "cursor" && value == "more") {
                    return second.clone();
                }
                Ok(serde_json::to_vec(&json!({"servers":[entry("test/new")],"metadata":{"nextCursor":"more"}})).unwrap())
            };
            assert!(catalog.refresh(&file, || registry("", &mut fetch)).is_err());
        }
        assert!(catalog.refresh(&file, || Ok(vec![entry("")])).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        assert!(Arc::ptr_eq(&old, &catalog.saved(&file).unwrap()));
    }

    #[test]
    fn catalog_reads_never_wait_for_a_refresh() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(CATALOG_FILE);
        let raw = vec![entry("test/saved"), json!({"command":"unsupported"})];
        let first = PackageCatalog::default();
        first.refresh(&file, || {
            assert!(first.saved(&file).is_none());
            Ok(raw.clone())
        }).unwrap();
        assert_eq!(serde_json::from_slice::<Vec<Value>>(&std::fs::read(&file).unwrap()).unwrap(), raw);
        let catalog = PackageCatalog::default();
        catalog.refresh(&file, || panic!("fetch")).unwrap();
        let saved = catalog.saved(&file).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0]["name"], "saved");
    }

    #[test]
    fn catalog_stops_before_the_end_of_an_endless_registry() {
        let mut pages = 0;
        let entries = registry("", |_, _| {
            pages += 1;
            Ok(serde_json::to_vec(&json!({"servers":[entry("test/a")],"metadata":{"nextCursor":pages.to_string()}})).unwrap())
        }).unwrap();
        assert_eq!((pages, entries.len()), (CATALOG_PAGES, CATALOG_PAGES));
    }

    #[test]
    fn catalog_ignores_corrupt_and_oversized_saved_files() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("catalog.json");
        assert!(load_saved(&file).is_none());
        std::fs::write(&file, b"[").unwrap();
        assert!(load_saved(&file).is_none());
        std::fs::write(&file, serde_json::to_vec(&vec![entry("test/large")]).unwrap()).unwrap();
        std::fs::OpenOptions::new().append(true).open(&file).unwrap()
            .set_len(CATALOG_BYTES + 1).unwrap();
        assert!(load_saved(&file).is_none());
    }
}

//! Global packages: the person's MCP servers, plugins and skills for every project, written by the
//! gateway to `$AGENTPACK_HOME/global-packages.json` and merged in memory below each project's own.
//!
//! Nothing here may stop a chat: an item that cannot be used is left out with one warning, and
//! one that failed to download, verify or stage stays out for a while instead of being retried.
use crate::{
    cli::definition::lock::Package,
    pack::checkout,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, SystemTime},
};

pub mod mcp_skills;

pub(crate) const FILE: &str = "global-packages.json";
const SKIPS: &str = "global-skips";
/// How long a failed item stays out before it is tried again.
const BACKOFF: Duration = Duration::from_secs(600);

#[derive(Default, Deserialize)]
#[serde(default)]
struct Index {
    /// This machine's mesh node ID, to tell its `local:` targets from another machine's.
    node: String,
    /// Read one by one, so a bad item costs only itself.
    packages: Vec<Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Item {
    id: String,
    kind: String,
    name: String,
    server: Value,
    lock: Value,
    login: String,
    created_at: i64,
    scopes: BTreeMap<String, bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Pins {
    packages: Vec<Package>,
    mcp_servers: Vec<Value>,
}

/// One item that applies to a workspace and passed the checks that need no disk.
#[derive(Clone)]
pub(crate) struct Selected {
    /// Names this exact content, so an edited item is tried again at once.
    pub(crate) key: String,
    /// `package "name"` or `MCP server "name"`, for messages.
    pub(crate) label: String,
    server: Option<(String, Value)>,
    pub(crate) packages: Vec<Package>,
    records: Vec<Value>,
}

/// What applies to one workspace, highest precedence first.
#[derive(Clone, Default)]
pub(crate) struct Set {
    pub(crate) items: Vec<Selected>,
    pub(crate) packages: Vec<Package>,
    pub(crate) servers: Vec<(String, Value)>,
    pub(crate) records: Vec<Value>,
    /// Absent when nothing applies, so fingerprints stay as they are without global packages.
    pub(crate) digest: Option<String>,
}

thread_local! {
    static IGNORED: Cell<bool> = const { Cell::new(false) };
    /// While a staging failure is traced to its item, the only items that load.
    static ONLY: RefCell<Option<BTreeSet<String>>> = const { RefCell::new(None) };
}

#[must_use]
pub(crate) struct Ignore(bool);

impl Drop for Ignore {
    fn drop(&mut self) {
        IGNORED.set(self.0);
    }
}

/// Strict-external runs and eject see no global packages while the guard lives.
pub(crate) fn ignore() -> Ignore {
    Ignore(IGNORED.replace(true))
}

fn session_worker() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "session-worker")
}

pub(crate) fn load(home: &Path, workspace: &Path) -> Set {
    if IGNORED.get() {
        return Set::default();
    }
    // A running chat keeps the set it started with; a session worker serves one chat.
    static STARTED: OnceLock<Vec<Selected>> = OnceLock::new();
    let mut items = keep(session_worker().then_some(&STARTED), || {
        read(home, workspace)
    });
    items.extend(mcp_skills::load(home, workspace));
    items.retain(|item| {
        if let Some(reason) = skip_reason(home, &item.key, session_worker()) {
            warn(&item.label, &reason);
            return false;
        }
        ONLY.with_borrow(|only| only.as_ref().is_none_or(|only| only.contains(&item.key)))
    });
    Set::of(items)
}

fn keep(
    cell: Option<&OnceLock<Vec<Selected>>>,
    read: impl FnOnce() -> Vec<Selected>,
) -> Vec<Selected> {
    match cell {
        Some(cell) => cell.get_or_init(read).clone(),
        None => read(),
    }
}

impl Set {
    pub(crate) fn of(items: Vec<Selected>) -> Self {
        let mut set = Self::default();
        let mut hash = Sha256::new();
        for item in &items {
            hash.update(item.key.as_bytes());
            set.records.extend(item.records.iter().cloned());
            let mut used = false;
            for package in &item.packages {
                if !set
                    .packages
                    .iter()
                    .any(|other| other.module == package.module)
                {
                    set.packages.push(package.clone());
                    used = true;
                }
            }
            if let Some((name, server)) = &item.server {
                if !set.servers.iter().any(|(other, _)| other == name) {
                    set.servers.push((name.clone(), server.clone()));
                    used = true;
                }
            }
            if !used {
                warn(&item.label, "another global entry provides it here");
            }
        }
        set.digest =
            (!items.is_empty()).then(|| crate::pm::frozen::provenance::hex(&hash.finalize()));
        set.items = items;
        set
    }
}

/// Says once per process why a global item is not there; true the first time.
pub(crate) fn warn(label: &str, reason: &str) -> bool {
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let line = format!("warning: skipped global {label}: {reason}");
    let first = SAID
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(line.clone());
    if first {
        eprintln!("{line}");
    }
    first
}

fn failed(label: &str, reason: &str) {
    if warn(label, reason) {
        crate::state::obs::command_failure(&["global-package".into()]);
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Skip {
    reason: String,
    /// The cache entries that were not there; the skip ends when all of them are.
    #[serde(default)]
    missing: Vec<String>,
}

/// Skips this process made or, in a session worker, saw.
static SKIPPED: Mutex<BTreeMap<(PathBuf, String), (Skip, SystemTime)>> =
    Mutex::new(BTreeMap::new());

pub fn cached(home: &Path, cache_key: &str) -> bool {
    std::fs::read_dir(home.join("cache").join(cache_key))
        .is_ok_and(|mut entries| entries.next().is_some())
}

/// Leaves an item out, here and in other processes, until it is worth trying again.
pub(crate) fn skip(home: &Path, item: &Selected, reason: &str, missing: Vec<String>) {
    failed(&item.label, reason);
    let skip = Skip {
        reason: reason.to_owned(),
        missing,
    };
    let directory = home.join(SKIPS);
    // Unwritable only costs another process its own attempt.
    if let Ok(bytes) = serde_json::to_vec(&skip) {
        let _ = super::files::atomic_write_private(&directory.join(&item.key), &bytes);
    }
    SKIPPED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(
            (home.to_owned(), item.key.clone()),
            (skip, SystemTime::now()),
        );
}

fn skip_reason(home: &Path, key: &str, worker: bool) -> Option<String> {
    let mut memory = SKIPPED.lock().unwrap_or_else(PoisonError::into_inner);
    let at = (home.to_owned(), key.to_owned());
    // A running chat does not gain an item it started without.
    if worker {
        if let Some((skip, _)) = memory.get(&at) {
            return Some(skip.reason.clone());
        }
    }
    let path = home.join(SKIPS).join(key);
    let written = super::files::read_regular(&path)
        .ok()
        .flatten()
        .and_then(|bytes| {
            let skip = serde_json::from_slice::<Skip>(&bytes).ok()?;
            Some((skip, path.metadata().and_then(|info| info.modified()).ok()?))
        });
    let (skip, since) = written.or_else(|| memory.get(&at).cloned())?;
    let expired = since.elapsed().is_ok_and(|age| age >= BACKOFF);
    let arrived = !skip.missing.is_empty() && skip.missing.iter().all(|key| cached(home, key));
    if expired || arrived {
        return None;
    }
    let reason = skip.reason.clone();
    if worker {
        memory.insert(at, (skip, since));
    }
    Some(reason)
}

/// Runs `stage`; when global items make it fail, leaves those out and runs it again. A failure
/// without them is the project's own and is returned as it was.
pub(crate) fn isolate<T, E: Display>(
    home: &Path,
    workspace: &Path,
    mut stage: impl FnMut() -> Result<T, E>,
) -> Result<T, E> {
    let error = match stage() {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let items = load(home, workspace).items;
    if items.is_empty() {
        return Err(error);
    }
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            ONLY.set(None);
        }
    }
    let restore = Restore;
    let mut kept = BTreeSet::new();
    ONLY.set(Some(kept.clone()));
    if stage().is_err() {
        return Err(error);
    }
    // One more item at a time, so two broken ones are both found.
    for item in &items {
        kept.insert(item.key.clone());
        ONLY.set(Some(kept.clone()));
        // Twice, so a passing failure such as a held staging lock blames no item.
        let failed = stage().is_err().then(|| {
            std::thread::sleep(Duration::from_millis(50));
            stage().err()
        });
        if let Some(Some(reason)) = failed {
            kept.remove(&item.key);
            skip(home, item, &reason.to_string(), Vec::new());
        }
    }
    drop(restore);
    stage()
}

/// The modules and MCP server names global items provide, wherever they apply. A mode may name
/// any of them, also where the item does not load.
#[derive(Default)]
pub(crate) struct Names {
    pub(crate) modules: BTreeSet<String>,
    pub(crate) servers: BTreeSet<String>,
}

pub(crate) fn names(home: &Path) -> Names {
    let mut names = Names::default();
    let file = super::files::read_regular(&home.join(FILE)).ok().flatten();
    let file: Value = file
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    for item in file["packages"].as_array().into_iter().flatten() {
        if item["kind"] == "mcp" {
            names
                .servers
                .extend(item["name"].as_str().map(str::to_owned));
        }
        for package in item["lock"]["packages"].as_array().into_iter().flatten() {
            let Some(module) = package["module"].as_str() else {
                continue;
            };
            names.modules.insert(module.to_owned());
            let key = package["cache_key"].as_str().unwrap_or_default();
            if key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                let mut servers = BTreeMap::new();
                let root = home.join("cache").join(key);
                crate::cli::definition::mcp::plugin_entries(&mut servers, &root, module);
                names.servers.extend(servers.into_keys());
            }
        }
    }
    names
}

/// The owner of a project key; a folder without a remote, or a bare `host/repo`, has none.
pub fn owner(key: &str) -> Option<&str> {
    if key.starts_with("local:") || key.starts_with("dir:") {
        return None;
    }
    let (owner, _) = key.rsplit_once('/')?;
    owner.contains('/').then_some(owner)
}

/// The narrowest target present decides: project, then owner, then `*`. Higher is narrower.
pub(crate) fn applies(
    scopes: &BTreeMap<String, bool>,
    project: Option<&str>,
    owner: Option<&str>,
) -> Option<u8> {
    [(2, project), (1, owner), (0, Some("*"))]
        .into_iter()
        .find_map(|(rank, key)| {
            let key = key?;
            // Origin keys are lowercased; local paths keep their case.
            let local = key.starts_with("local:") || key.starts_with("dir:");
            scopes
                .iter()
                .find(|(target, _)| *target == key || !local && target.eq_ignore_ascii_case(key))
                .map(|(_, on)| on.then_some(rank))
        })?
}

fn read(home: &Path, workspace: &Path) -> Vec<Selected> {
    let path = home.join(FILE);
    let index = super::files::read_regular(&path).and_then(|bytes| {
        let Some(bytes) = bytes else {
            return Ok(Index::default());
        };
        serde_json::from_slice::<Index>(&bytes)
            .map_err(|_| format!("invalid JSON in {}", path.display()))
    });
    let index = match index {
        Ok(index) => index,
        Err(reason) => {
            failed("packages", &reason);
            return Vec::new();
        }
    };
    if index.packages.is_empty() {
        return Vec::new();
    }
    let entries: Vec<Item> = index
        .packages
        .iter()
        .enumerate()
        .filter_map(|(position, value)| {
            Item::deserialize(value)
                .map_err(|_| {
                    let name = value["name"]
                        .as_str()
                        .map_or_else(|| format!("#{}", position + 1), |name| format!("{name:?}"));
                    failed(&format!("item {name}"), "its entry is invalid");
                })
                .ok()
        })
        .collect();
    let canonical = |path: &Path| checkout::canonical(path).unwrap_or_else(|_| path.to_owned());
    let workspace = canonical(workspace);
    // Crew thread turns run in the agent's own folder and get none; Builds run in projects.
    if workspace.starts_with(canonical(&home.join("crew"))) {
        return Vec::new();
    }
    // Git is read only when some item targets an owner or a project.
    let repo = entries
        .iter()
        .any(|item| item.scopes.keys().any(|target| target != "*"))
        .then(|| gix::discover(&workspace).ok())
        .flatten();
    let origin = repo.as_ref().and_then(|repo| {
        let remote = repo.find_remote("origin").ok()?;
        let url = remote
            .url(gix::remote::Direction::Fetch)?
            .to_bstring()
            .to_string();
        checkout::origin_key(home, &url)
    });
    let owner = origin.as_deref().and_then(owner);
    let common = repo.as_ref().map(|repo| canonical(repo.common_dir()));
    let mut items: Vec<_> = entries
        .into_iter()
        .filter_map(|item| {
            // Without a remote the project key is this machine's Git directory or plain folder.
            let project = origin.as_deref().or_else(|| {
                item.scopes
                    .keys()
                    .find(|target| is_here(target, &index.node, common.as_deref(), &workspace))
                    .map(String::as_str)
            });
            let rank = applies(&item.scopes, project, owner)?;
            Some((rank, item))
        })
        .collect();
    items.sort_by(|(left_rank, left), (right_rank, right)| {
        (Reverse(left_rank), Reverse(left.created_at), &left.id).cmp(&(
            Reverse(right_rank),
            Reverse(right.created_at),
            &right.id,
        ))
    });
    items
        .into_iter()
        .filter_map(|(_, item)| select(item))
        .collect()
}

fn is_here(target: &str, node: &str, common: Option<&Path>, workspace: &Path) -> bool {
    let (folder, rest) = match (target.strip_prefix("local:"), target.strip_prefix("dir:")) {
        (Some(rest), _) => (false, rest),
        (_, Some(rest)) => (true, rest),
        _ => return false,
    };
    let Some((owner, path)) = rest.split_once(':') else {
        return false;
    };
    // A file that names no node matches no folder: another machine's path must never apply.
    !node.is_empty()
        && owner == node
        && match common {
            Some(common) => !folder && common == Path::new(path),
            None => folder && workspace.starts_with(path),
        }
}

/// The checks a file entry must pass before anything is read for it.
fn select(item: Item) -> Option<Selected> {
    let named = if item.name.is_empty() {
        &item.id
    } else {
        &item.name
    };
    let noun = if item.kind == "mcp" {
        "MCP server"
    } else {
        "package"
    };
    let label = format!("{noun} {named:?}");
    let record = (
        &item.kind,
        &item.name,
        &item.server,
        &item.lock,
        &item.login,
    );
    let record = serde_json::to_vec(&record).unwrap_or_default();
    let key = crate::pm::frozen::provenance::hex(&Sha256::digest(record));
    match check(item) {
        Ok((server, packages, records)) => Some(Selected {
            key,
            label,
            server,
            packages,
            records,
        }),
        Err(reason) => {
            failed(&label, &reason);
            None
        }
    }
}

type Parts = (Option<(String, Value)>, Vec<Package>, Vec<Value>);

fn check(item: Item) -> Result<Parts, String> {
    let pins = Option::<Pins>::deserialize(&item.lock)
        .map_err(|_| "its lock is invalid")?
        .unwrap_or_default();
    let mut records = pins.mcp_servers;
    for record in &mut records {
        let record = record.as_object_mut().ok_or("its lock is invalid")?;
        // Accept both pack.lock's spelling and the decoded one.
        for (written, read) in [
            ("allow_unpinned", "allowUnpinned"),
            ("tree_digest", "treeDigest"),
        ] {
            if let Some(value) = record.remove(written) {
                record.insert(read.into(), value);
            }
        }
    }
    let hex = |text: &str| {
        text.len() == 64
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    for package in &pins.packages {
        if package.module.is_empty() || !hex(&package.cache_key) {
            return Err("it has an invalid cache_key".into());
        }
        if !package
            .content_hash
            .strip_prefix("sha256-tree-v2:")
            .is_some_and(hex)
        {
            return Err("it has no usable content_hash".into());
        }
    }
    match item.kind.as_str() {
        "mcp" => {
            let mut definition = item
                .server
                .as_object()
                .cloned()
                .ok_or("it has no server definition")?;
            definition.insert("name".into(), item.name.into());
            let (name, mut definition) = server(definition)?;
            if !item.login.is_empty() {
                definition["credential"] = item.login.into();
            }
            Ok((Some((name, definition)), pins.packages, records))
        }
        "plugin" | "skill" if !pins.packages.is_empty() => Ok((None, pins.packages, records)),
        "plugin" | "skill" => Err("it has no pinned packages".into()),
        _ => Err("this version does not know its kind".into()),
    }
}

#[cfg(test)]
mod tests;

const BAD_SERVER: &str = "a server needs a name of letters, numbers, hyphens or underscores and either a command or an http(s) URL";

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Checks a `[mcp.servers.NAME]` definition with its name and refuses literal secrets.
pub fn server(mut server: Map<String, Value>) -> Result<(String, Value), String> {
    let name = server.remove("name");
    let name = name
        .as_ref()
        .and_then(Value::as_str)
        .filter(|name| valid_name(name))
        .ok_or(BAD_SERVER)?;
    let reference =
        regex_lite::Regex::new(r"^(?:(?:Bearer|Basic|Token) )?\$\{[A-Za-z_][A-Za-z0-9_]*\}$")
            .map_err(|_| "gateway operation failed")?;
    let is_reference = |value: &Value| value.as_str().is_some_and(|text| reference.is_match(text));
    let remote = server.contains_key("url");
    for (key, field) in &server {
        let valid = match key.as_str() {
            "command" | "cwd" => {
                !remote && field.as_str().is_some_and(|text| !text.trim().is_empty())
            }
            "args" => {
                !remote
                    && field
                        .as_array()
                        .is_some_and(|args| args.iter().all(Value::is_string))
            }
            "type" => remote && matches!(field.as_str(), Some("" | "http" | "sse")),
            "url" => {
                let url = field
                    .as_str()
                    .and_then(|url| url::Url::parse(url).ok())
                    .ok_or(BAD_SERVER)?;
                if !url.username().is_empty() || url.password().is_some() {
                    return Err(secret("The URL"));
                }
                matches!(url.scheme(), "http" | "https") && url.host_str().is_some()
            }
            "env" | "headers" => {
                let values = field.as_object().ok_or(BAD_SERVER)?;
                if let Some((name, _)) = values.iter().find(|(_, value)| !is_reference(value)) {
                    let kind = if key == "env" { "Env" } else { "Header" };
                    return Err(secret(&format!("{kind} {name}")));
                }
                remote == (key == "headers")
            }
            "oauth" => {
                let values = field.as_object().ok_or(BAD_SERVER)?;
                if let Some((name, _)) = values.iter().find(|(name, value)| {
                    name.to_ascii_lowercase().contains("secret") && !is_reference(value)
                }) {
                    return Err(secret(&format!("OAuth {name}")));
                }
                remote
            }
            _ => false,
        };
        if !valid {
            return Err(BAD_SERVER.into());
        }
    }
    if !remote && !server.contains_key("command") {
        return Err(BAD_SERVER.into());
    }
    Ok((name.to_owned(), server.into()))
}

fn secret(place: &str) -> String {
    format!(
        "{place} holds a secret. Save it in the Vault first, then use a ${{VAR}} reference or a Vault login."
    )
}

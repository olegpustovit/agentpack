//! Global packages: MCP servers and packages every new chat loads, outside any project.
//! Rows live in the replicated `mesh_settings` table, one per item and one per item and target, so
//! edits of different targets on two machines merge. The gateway writes the local account's live
//! items to `global-packages.json`, which launches read.
use super::{checkout, library::saved, *};
use crate::cli::definition::{self, lock::Lock, mcp::settings as mcp_settings};
use crate::gateway::credentials::mcp::login_url;
use crate::state::obs;
use serde::{Deserialize, Serialize};
use serde_json::{json as value, Map, Value};
use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

const FILE: &str = "global-packages.json";
const EVERYWHERE: &str = "*";
/// How long a removed item can be restored.
const UNDO_MS: i64 = 86_400_000;
const FAILED: Failure = (500, "gateway operation failed");
const NOT_FOUND: Failure = (404, "global package not found");
const DUPLICATE: Failure = (409, "This package or server is already global.");
const BAD_SERVER: &str = "a server needs a name of letters, numbers, hyphens or underscores and either a command or an http(s) URL";
const UNKNOWN_FOLDER: Failure = (400, "choose a recent folder from this node");
const NO_SERVER: Failure = (404, "project MCP server not found");
const BAD_SCOPE: Failure = (
    400,
    "scope must be *, an owner such as github.com/acme, or a project key",
);
const UNREPLICATED: Failure = (
    503,
    "The Library revision is not available here. Retry after replication.",
);
const LIBRARY: &str = "library/";

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Item {
    id: String,
    kind: String,
    name: String,
    server: Value,
    spec: String,
    lock: Value,
    login: String,
    created_at: i64,
    removed_at: i64,
    #[serde(skip)]
    scopes: BTreeMap<String, bool>,
}

impl Item {
    /// The item as the local file and the API show it.
    fn entry(&self) -> Value {
        let mut entry = value!(self);
        entry.as_object_mut().unwrap().remove("removed_at");
        entry["scopes"] = value!(self.scopes);
        entry
    }

    fn view(&self) -> Value {
        let mut view = self.entry();
        let summary = if self.spec.starts_with(LIBRARY) {
            "Library".to_owned()
        } else if self.kind == "mcp" {
            self.server["url"]
                .as_str()
                .and_then(|url| url::Url::parse(url).ok())
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| {
                    self.server["command"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned()
                })
        } else {
            self.lock["packages"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|package| package["direct"] == true)
                .and_then(|package| package["module"].as_str())
                .unwrap_or(&self.spec)
                .trim_start_matches("github.com/")
                .to_owned()
        };
        view["summary"] = summary.into();
        view
    }

    fn duplicates(&self, other: &Item) -> bool {
        other.id != self.id
            && other.removed_at == 0
            && (other.kind == self.kind && other.name.eq_ignore_ascii_case(&self.name)
                || !self.spec.is_empty() && other.spec == self.spec)
    }
}

fn enabled_account(db: &mut Handle, call: &Call) -> Result<lifecycle::LocalAccount, Failure> {
    let account = account(db, call)?;
    if account.email.is_empty() {
        return Err((403, "an enabled account is required for global packages"));
    }
    Ok(account)
}

fn email(db: &mut Handle, call: &Call) -> Result<String, Failure> {
    Ok(enabled_account(db, call)?.email)
}

/// The rows under `prefix`, keyed by what follows it.
fn rows(db: &mut Handle, prefix: &str) -> Result<Vec<(String, String)>, Failure> {
    let mut rows = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT substr(key,length(?1)+1), value FROM mesh_settings WHERE substr(key,1,length(?1))=?1",
        &[&text_param(prefix)],
        2,
        |row| {
            rows.push((db_string(row)?, db_string(row)?));
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    Ok(rows)
}

fn set_row(db: &mut Handle, key: &str, value: Option<&str>) -> Result<(), Failure> {
    match value {
        Some(value) => execute(
            db,
            DB_EXEC,
            &[
                b"INSERT INTO mesh_settings(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                &text_param(key),
                &text_param(value),
            ],
        ),
        None => execute(db, DB_EXEC, &[b"DELETE FROM mesh_settings WHERE key=?", &text_param(key)]),
    }
    .map_err(|_| UNAVAILABLE)
}

/// Every item of the account, removed ones included, oldest first.
fn load(db: &mut Handle, email: &str) -> Result<Vec<Item>, Failure> {
    let mut items: BTreeMap<String, Item> = rows(db, &format!("global_package/{email}/"))?
        .into_iter()
        .filter_map(|(id, body)| {
            serde_json::from_str::<Item>(&body)
                .ok()
                .filter(|item| item.id == id)
        })
        .map(|item| (item.id.clone(), item))
        .collect();
    for (key, on) in rows(db, &format!("global_scope/{email}/"))? {
        if let Some((id, target)) = key.split_once('/') {
            if let Some(item) = items.get_mut(id) {
                item.scopes.insert(target.to_owned(), on == "1");
            }
        }
    }
    let mut items: Vec<_> = items.into_values().collect();
    items.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    Ok(items)
}

fn find(items: Vec<Item>, id: &str) -> Result<Item, Failure> {
    items
        .into_iter()
        .find(|item| item.id == id)
        .ok_or(NOT_FOUND)
}

fn save(db: &mut Handle, email: &str, item: &Item) -> Result<(), Failure> {
    let body = serde_json::to_string(item).map_err(|_| FAILED)?;
    set_row(
        db,
        &format!("global_package/{email}/{}", item.id),
        Some(&body),
    )
}

fn set_scope(
    db: &mut Handle,
    email: &str,
    id: &str,
    target: &str,
    on: Option<bool>,
) -> Result<(), Failure> {
    let on = on.map(|on| if on { "1" } else { "0" });
    set_row(db, &format!("global_scope/{email}/{id}/{target}"), on)
}

/// Deletes items whose undo window has passed; part of a later write's transaction.
fn purge(db: &mut Handle, email: &str) -> Result<(), Failure> {
    let cutoff = now_ms()? - UNDO_MS;
    for item in load(db, email)? {
        if item.removed_at > 0 && item.removed_at < cutoff {
            for target in item.scopes.keys() {
                set_scope(db, email, &item.id, target, None)?;
            }
            set_row(db, &format!("global_package/{email}/{}", item.id), None)?;
        }
    }
    Ok(())
}

/// The live items of the account bound to this machine.
fn live(db: &mut Handle) -> Result<Vec<Item>, Failure> {
    let mut items = match lifecycle::local_account(db)? {
        Some(account) => load(db, &account.email)?,
        None => Vec::new(),
    };
    items.retain(|item| item.removed_at == 0);
    Ok(items)
}

pub(crate) fn report(home: &Path, name: &str, reason: &str) {
    if let Ok(logs) = obs::runtime::Runtime::start(home) {
        super::super::replication::failure(&logs, name, reason);
    }
}

/// Brings `global-packages.json` up to date. A failure is recorded and left to the next write, so it
/// never holds back the credential index or a change already saved.
pub(in crate::gateway) fn write_file(db: &mut Handle, home: &Path) {
    if let Err((_, reason)) = publish(db, home) {
        report(home, "gateway.global_file", reason);
    }
}

fn publish(db: &mut Handle, home: &Path) -> Result<(), Failure> {
    // Handlers and resolve threads both write; the later read must be the later write.
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let items = live(db)?;
    let path = home.join(FILE);
    if items.is_empty()
        && path
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(());
    }
    let entries: Vec<_> = items.iter().map(Item::entry).collect();
    // Launches tell this machine's `local:` and `dir:` targets from another's by it.
    let file = value!({"node": mesh::node_id(db)?, "packages": entries});
    let bytes = serde_json::to_vec_pretty(&file).map_err(|_| FAILED)?;
    if lifecycle::regular(&path).map_err(|_| UNAVAILABLE)?
        && std::fs::read(&path).is_ok_and(|previous| previous == bytes)
    {
        return Ok(());
    }
    super::super::credentials::harnesses::atomic_write_private(&path, &bytes)
        .map_err(|_| UNAVAILABLE)?;
    prefetch(
        home.to_owned(),
        items.into_iter().map(|item| item.lock).collect(),
    );
    Ok(())
}

/// A Library package's content may replicate after the item that pins it.
pub(in crate::gateway) fn fetch_pins(db: &mut Handle, home: &Path) {
    match live(db) {
        Ok(items) => prefetch(
            home.to_owned(),
            items.into_iter().map(|item| item.lock).collect(),
        ),
        Err((_, reason)) => report(home, "gateway.global_prefetch", reason),
    }
}

/// Fetches and verifies what the pins name and this machine lacks, so a launch finds it cached:
/// GitHub packages by download, Library packages from the replicated registry.
fn prefetch(home: PathBuf, locks: Vec<Value>) {
    let cache = home.join("cache");
    let locks: Vec<_> = locks
        .into_iter()
        .filter(|lock| {
            lock["packages"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|package| {
                    package["cache_key"]
                        .as_str()
                        .is_some_and(|key| !cache.join(key).exists())
                })
        })
        .collect();
    if locks.is_empty() {
        return;
    }
    let worker = {
        let home = home.clone();
        move || {
            // One download at a time: the periodic retry finds what an earlier one brought.
            static FETCHING: Mutex<()> = Mutex::new(());
            let _fetching = FETCHING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            for lock in locks {
                let fetched = (|| {
                    let mut pm = libraries::load_pinned("pm")?.allocate()?;
                    let lock: Lock =
                        serde_json::from_value(lock).map_err(|error| error.to_string())?;
                    definition::fetch_missing(&mut pm, &home, &lock)?;
                    for package in &lock.packages {
                        definition::package::verify(&mut pm, &home, package)?;
                    }
                    Ok::<_, String>(())
                })();
                if let Err(reason) = fetched {
                    report(&home, "gateway.global_prefetch", &reason);
                }
            }
        }
    };
    if std::thread::Builder::new()
        .name("global-prefetch".into())
        .spawn(worker)
        .is_err()
    {
        report(
            &home,
            "gateway.global_prefetch",
            "start package prefetch failed",
        );
    }
}

/// The `pack.lock` `ap add SPEC` writes, resolved in a throwaway folder so no project is touched.
fn resolve(home: &Path, spec: &str, update: bool) -> Result<Lock, Failure> {
    let folder = tempfile::tempdir().map_err(|_| FAILED)?;
    let root = checkout::canonical(folder.path()).map_err(|_| FAILED)?;
    let edit = |action: &str, spec: &str| {
        definition::edit_dependency(home, &root, &root, action, spec)
            .map_err(|failure| if spec.starts_with(LIBRARY) { UNREPLICATED } else { failure })
    };
    edit("add", spec)?;
    let lock = read_lock(&root)?;
    if !update {
        return Ok(lock);
    }
    // `add` may answer a branch from cached metadata; `update` asks GitHub again.
    for package in lock.packages.iter().filter(|package| package.direct) {
        edit("update", &package.module)?;
    }
    read_lock(&root)
}

fn read_lock(root: &Path) -> Result<Lock, Failure> {
    let path = root.join("pack.lock");
    let text = std::fs::read_to_string(&path).map_err(|_| FAILED)?;
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    definition::lock::load_text(&mut pm, &path, &text).map_err(|_| FAILED)
}

fn fragment(lock: &Lock) -> Value {
    let packages: Vec<_> = lock
        .packages
        .iter()
        .map(|p| {
            value!({"module": p.module, "direct": p.direct, "kind": p.kind, "url": p.url,
                "owner": p.owner, "repo": p.repo, "path": p.path, "commit": p.commit,
                "cache_key": p.cache_key, "content_hash": p.content_hash, "name": p.name})
        })
        .collect();
    value!({"packages": packages, "mcp_servers": lock.mcp_servers})
}

/// The pinned record `ap mcp add` writes for an npm server, when its registry answers.
fn pin(home: &Path, name: &str, server: &Value) -> Option<Value> {
    let mut input = server.as_object()?.clone();
    input.get("command")?;
    input.retain(|key, _| matches!(key.as_str(), "command" | "args" | "cwd"));
    input.insert("name".into(), name.into());
    let input: mcp_settings::Server = serde_json::from_value(input.into()).ok()?;
    let folder = tempfile::tempdir().ok()?;
    let root = checkout::canonical(folder.path()).ok()?;
    std::fs::write(
        root.join("pack.lock"),
        "lockfile_version = 3\n\n[meta]\nname = 'global'\nversion = '0.0.1'\n",
    )
    .ok()?;
    let none = BTreeMap::new();
    mcp_settings::apply(
        home,
        &root,
        &root,
        &[input],
        &[],
        &BTreeMap::new(),
        &BTreeMap::new(),
        &none,
    )
    .ok()?;
    let record = read_lock(&root)
        .ok()?
        .mcp_servers
        .into_iter()
        .find(|record| record["name"] == name && record["status"] == "pinned")?;
    Some(value!({"packages": [], "mcp_servers": [record]}))
}

/// Resolves an item's pins from its spec or server definition. Slow: it asks GitHub or a registry.
fn pin_item(home: &Path, item: &mut Item, update: bool) -> Result<(), Failure> {
    if item.spec.is_empty() {
        // An unreachable registry keeps the previous pin, and a new server goes without one.
        if let Some(lock) = pin(home, &item.name, &item.server) {
            item.lock = lock;
        }
        return Ok(());
    }
    let lock = resolve(home, &item.spec, update)?;
    let direct: Vec<_> = lock
        .packages
        .iter()
        .filter(|package| package.direct)
        .collect();
    let first = direct.first().ok_or(FAILED)?;
    item.kind = first.kind.clone();
    // A marketplace lists several plugins; the item is then named for its repository.
    item.name = match direct.as_slice() {
        [only] if !only.name.is_empty() => only.name.clone(),
        [only] => only
            .module
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned(),
        _ => first.repo.clone(),
    };
    item.lock = fragment(&lock);
    Ok(())
}

/// A scope target in the form `checkout::key` and launches compare.
fn target(raw: &str) -> Result<String, Failure> {
    if raw == EVERYWHERE {
        return Ok(raw.into());
    }
    if raw.len() > 1024 || raw.chars().any(char::is_control) {
        return Err(BAD_SCOPE);
    }
    if raw.starts_with("local:") || raw.starts_with("dir:") {
        return Ok(raw.into());
    }
    let (host, path) = raw.trim_end_matches('/').split_once('/').ok_or(BAD_SCOPE)?;
    if !host.contains('.') || path.split('/').any(str::is_empty) {
        return Err(BAD_SCOPE);
    }
    let host = host.to_ascii_lowercase();
    Ok(if host == "github.com" {
        format!("{host}/{}", path.to_lowercase())
    } else {
        format!("{host}/{path}")
    })
}

/// Library packages are the owner's, as in a project install, and the registry says why one is
/// unavailable before anything resolves.
fn check_library(g: &mut Gateway, call: &Call, spec: &str) -> Result<(), Failure> {
    if !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    saved::cache::resolve(g.db, spec, true)?;
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Checks a `[mcp.servers.NAME]` definition with its name and refuses literal secrets.
pub(crate) fn server(mut server: Map<String, Value>) -> Result<(String, Value), String> {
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

/// A project's own server as a global one, with the Vault login that project uses for it.
/// The inner error is a refusal to show the person.
fn project_server(
    db: &mut Handle,
    home: &Path,
    email: &str,
    (directory, node): &(PathBuf, String),
    name: &str,
) -> Result<Result<(Value, String), String>, Failure> {
    let definition = super::packages::definition(home, directory, node)?;
    let (lock, project) = super::packages::project_files(&mut None, &definition)?;
    let entry = definition::mcp::entries(home, directory, &lock, &project)
        .remove(name)
        .filter(|entry| entry.source != "plugin");
    let Some(Value::Object(mut fields)) = entry.map(|entry| entry.server) else {
        return Err(NO_SERVER);
    };
    let text = |key: &str| fields.get(key).and_then(Value::as_str).unwrap_or_default();
    let mut login = text("credential").to_owned();
    let authorized = fields
        .get("headers")
        .and_then(Value::as_object)
        .is_some_and(|headers| {
            headers
                .keys()
                .any(|key| key.eq_ignore_ascii_case("authorization"))
        });
    if let Some(url) = login_url(text("url"))
        .ok()
        .filter(|_| login.is_empty() && !authorized)
    {
        let file = checkout::state_dir(home, &definition).join("mcp-logins.json");
        let (_, mut chosen) = super::mcp_bindings::read::<String>(&file)?;
        login = chosen.remove(&url).unwrap_or_default();
    }
    if !login.is_empty() {
        // A manifest may name the login by its label.
        let choices = super::super::credentials::mcp::credential_choices(db, email)?;
        login = choices.iter().find(|c| c.id == login)
            .or_else(|| choices.iter().find(|c| c.label == login))
            .map(|choice| choice.id.clone()).unwrap_or_default();
    }
    fields.retain(|key, field| {
        let empty = field.is_null()
            || field.as_str().is_some_and(str::is_empty)
            || field.as_array().is_some_and(Vec::is_empty)
            || field.as_object().is_some_and(Map::is_empty);
        !empty
            && matches!(
                key.as_str(),
                "command" | "cwd" | "args" | "type" | "url" | "env" | "headers" | "oauth"
            )
    });
    if !fields.contains_key("url") {
        fields.remove("type");
    }
    fields.insert("name".into(), name.into());
    Ok(server(fields).map(|(_, server)| (server, login)))
}

/// Owners to offer as scopes: connected GitHub accounts, the organizations last listed for them,
/// and the owners of projects with chats. Nothing here asks GitHub.
fn owners(g: &mut Gateway, account: &lifecycle::LocalAccount) -> Result<Vec<Value>, Failure> {
    let email = account.email.as_str();
    use super::super::credentials::git_identities::{deliver_git_identity, load_identities};
    let mut names = BTreeMap::<String, (String, usize)>::new();
    let mut codec = g.credentials.codec().ok();
    let mut ids = Vec::new();
    let mut logins = Vec::new();
    for row in load_identities(g.db, email)? {
        // An identity this machine cannot open still keeps the list.
        if let Ok(secret) = deliver_git_identity(g.archive.home, &mut codec, &row) {
            logins.push(secret.gh_login.clone());
        }
        ids.push(row.id);
    }
    logins.extend(super::super::sessions::github::cached_owners(&ids));
    for name in logins.into_iter().filter(|name| !name.is_empty()) {
        names.entry(name.to_lowercase()).or_insert((name, 0));
    }
    let mut projects = Vec::new();
    bound_rows(
        g.db,
        DB_PREPARE,
        format!(
            "SELECT DISTINCT project_key FROM sessions WHERE project_key LIKE 'github.com/%' AND {}",
            crate::gateway::saved_sessions::ACCOUNT_VISIBLE
        )
        .as_bytes(),
        &[&text_param(&account.incarnation)],
        1,
        |row| {
            projects.push(db_string(row)?);
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    for key in projects {
        if let Some((owner, _)) = key["github.com/".len()..].split_once('/') {
            names
                .entry(owner.to_lowercase())
                .or_insert((owner.to_owned(), 0))
                .1 += 1;
        }
    }
    Ok(names
        .into_iter()
        .map(|(key, (name, projects))| value!({"key": format!("github.com/{key}"), "name": name, "projects": projects}))
        .collect())
}

pub(in crate::gateway) fn list(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = enabled_account(g.db, call)?;
    let mut project = Value::Null;
    if let Some(directory) = call
        .arg("directory")
        .filter(|d| !d.is_empty())
        .map(Path::new)
    {
        if !directory.is_absolute() {
            return Err((400, "folder path must be absolute"));
        }
        let node = mesh::node_id(g.db)?;
        if let Some(key) = checkout::canonical(directory)
            .ok()
            .and_then(|d| checkout::key(&d, &node))
        {
            let owner = crate::launch::global::owner(&key).map(str::to_owned);
            project = value!({"key": key, "owner": owner});
        }
    }
    let packages: Vec<_> = load(g.db, &account.email)?
        .iter()
        .filter(|item| item.removed_at == 0)
        .map(Item::view)
        .collect();
    let owners = owners(g, &account)?;
    super::json(value!({"packages": packages, "owners": owners, "project": project}))
}

type Work = Box<dyn FnOnce(&mut Handle, &Path) -> Result<Reply, Failure> + Send>;

/// Runs work that may ask GitHub or a registry off the gateway's main loop.
fn off_handler(g: &mut Gateway, request: Request, call: &Call, work: Result<Work, Failure>) {
    match work {
        Ok(work) => call.background(g, request, move |home, event| {
            let reply = crate::gateway::sessions::connection()
                .map_err(|_| UNAVAILABLE)
                .and_then(|mut db| work(&mut db, home));
            if let Err((500.., message)) = &reply {
                event.lock().unwrap().fail(message);
            }
            reply
        }),
        Err(failure) => call.finish(request, Err(failure)),
    }
}

pub(in crate::gateway) fn create(g: &mut Gateway, mut request: Request, call: &Call) {
    let work = prepare_create(g, &mut request, call);
    off_handler(g, request, call, work)
}

fn prepare_create(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Work, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        spec: String,
        server: Option<Map<String, Value>>,
        /// With `name`: share the server this project defines.
        directory: Option<String>,
        name: Option<String>,
        scopes: Option<Vec<String>>,
    }
    let email = email(g.db, call)?;
    let input: Input = super::read(request)?;
    let targets = input
        .scopes
        .unwrap_or_else(|| vec![EVERYWHERE.into()])
        .iter()
        .map(|raw| target(raw))
        .collect::<Result<Vec<_>, _>>()?;
    let mut item = Item {
        id: format!("gp-{}", crate::gateway::sessions::start::random_hex(12)?),
        spec: input.spec.trim().to_owned(),
        created_at: now_ms()?,
        scopes: targets.into_iter().map(|target| (target, true)).collect(),
        ..Item::default()
    };
    let mut from_project = None;
    match (input.server, input.directory, input.name) {
        (Some(definition), None, None) if item.spec.is_empty() => {
            (item.name, item.server) = match server(definition) {
                Ok(server) => server,
                Err(message) => {
                    return Ok(Box::new(move |_, _| {
                        Ok(crate::gateway::error(400, &message))
                    }));
                }
            };
            item.kind = "mcp".into();
        }
        (None, Some(directory), Some(name)) if item.spec.is_empty() => {
            let directory = Path::new(&directory);
            if !super::known_project_directory(g, call, directory)? {
                return Err(UNKNOWN_FOLDER);
            }
            let directory = checkout::canonical(directory).map_err(|_| UNKNOWN_FOLDER)?;
            from_project = Some((directory, mesh::node_id(g.db)?));
            (item.name, item.kind) = (name, "mcp".into());
        }
        (None, None, None) if item.spec.starts_with(LIBRARY) => check_library(g, call, &item.spec)?,
        // A folder path would become a dependency on files only this machine has.
        (None, None, None)
            if !Path::new(&item.spec).is_absolute()
                && !item.spec.starts_with(['.', '/', '\\', '~'])
                && !item.spec.split(['/', '\\']).any(|part| part == "..")
                && definition::github::Source::from_spec(&item.spec).is_ok() => {}
        _ => {
            return Err((
                400,
                "send either a package source such as owner/repo or an MCP server",
            ));
        }
    }
    // Refuse a known duplicate before downloading anything.
    if load(g.db, &email)?
        .iter()
        .any(|other| item.duplicates(other))
    {
        return Err(DUPLICATE);
    }
    Ok(Box::new(move |db, home| {
        if let Some(project) = from_project {
            match project_server(db, home, &email, &project, &item.name)? {
                Ok((server, login)) => (item.server, item.login) = (server, login),
                Err(message) => return Ok(crate::gateway::error(400, &message)),
            }
        }
        pin_item(home, &mut item, false)?;
        transaction(db, true, |db| {
            if load(db, &email)?.iter().any(|other| item.duplicates(other)) {
                return Err(DUPLICATE);
            }
            purge(db, &email)?;
            save(db, &email, &item)?;
            for (target, on) in &item.scopes {
                set_scope(db, &email, &item.id, target, Some(*on))?;
            }
            Ok(())
        })?;
        write_file(db, home);
        super::json(item.view())
    }))
}

pub(in crate::gateway) fn update(g: &mut Gateway, mut request: Request, call: &Call) {
    let work = prepare_update(g, &mut request, call);
    off_handler(g, request, call, work)
}

fn prepare_update(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Work, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        login: Option<String>,
        /// A server's new name; a package is named by its source.
        name: Option<String>,
        removed: Option<bool>,
        #[serde(default)]
        update: bool,
    }
    let email = email(g.db, call)?;
    let id = call.param("id")?;
    let input: Input = super::read(request)?;
    if input.removed == Some(true) {
        return Err((400, "use DELETE to remove a global package"));
    }
    let item = find(load(g.db, &email)?, &id)?;
    if item.removed_at > 0 && input.removed.is_none() {
        return Err(NOT_FOUND);
    }
    if let Some(login) = input.login.as_deref().filter(|login| !login.is_empty()) {
        let owned = super::scalar(
            g.db,
            b"SELECT id FROM mcp_credentials WHERE id=? AND account=?",
            &[&text_param(login), &text_param(&email)],
        )?;
        if owned.is_none() || item.kind != "mcp" {
            return Err((404, "MCP credential not found"));
        }
    }
    if input.name.as_deref().is_some_and(|name| item.kind != "mcp" || !valid_name(name)) {
        return Err((400, "a server name takes letters, numbers, hyphens or underscores"));
    }
    let mut pinned = item;
    if input.update && pinned.spec.starts_with(LIBRARY) {
        // An update follows the current saved revision, also past a commit the spec named.
        let end = pinned.spec.find('@').unwrap_or(pinned.spec.len());
        pinned.spec.truncate(end);
        check_library(g, call, &pinned.spec)?;
    }
    Ok(Box::new(move |db, home| {
        if input.update {
            pin_item(home, &mut pinned, true)?;
        }
        let item = transaction(db, true, |db| {
            // Another request may have changed the item while this one resolved.
            let mut item = find(load(db, &email)?, &id)?;
            if input.update {
                (item.kind, item.name, item.spec, item.lock) =
                    (pinned.kind, pinned.name, pinned.spec, pinned.lock);
            }
            if let Some(login) = input.login {
                item.login = login;
            }
            let restored = input.removed == Some(false) && item.removed_at > 0;
            if restored {
                item.removed_at = 0;
            }
            if let Some(name) = &input.name {
                item.name.clone_from(name);
                // Its pin is found by name.
                for record in item.lock["mcp_servers"].as_array_mut().into_iter().flatten() {
                    record["name"] = name.as_str().into();
                }
            }
            if (restored || input.name.is_some())
                && load(db, &email)?.iter().any(|other| item.duplicates(other))
            {
                return Err(DUPLICATE);
            }
            save(db, &email, &item)?;
            purge(db, &email)?;
            Ok(item)
        })?;
        write_file(db, home);
        super::json(item.view())
    }))
}

pub(in crate::gateway) fn scopes(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        set: BTreeMap<String, Option<bool>>,
    }
    let email = email(g.db, call)?;
    let id = call.param("id")?;
    let input: Input = super::read(request)?;
    let set = input
        .set
        .into_iter()
        .map(|(raw, on)| Ok((target(&raw)?, on)))
        .collect::<Result<Vec<_>, Failure>>()?;
    let item = transaction(g.db, true, |db| {
        if find(load(db, &email)?, &id)?.removed_at > 0 {
            return Err(NOT_FOUND);
        }
        for (target, on) in &set {
            set_scope(db, &email, &id, target, *on)?;
        }
        purge(db, &email)?;
        find(load(db, &email)?, &id)
    })?;
    write_file(g.db, g.archive.home);
    super::json(item.view())
}

pub(in crate::gateway) fn remove(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let email = email(g.db, call)?;
    let id = call.param("id")?;
    transaction(g.db, true, |db| {
        let mut item = find(load(db, &email)?, &id)?;
        if item.removed_at == 0 {
            item.removed_at = now_ms()?;
            save(db, &email, &item)?;
        }
        purge(db, &email)
    })?;
    write_file(g.db, g.archive.home);
    Ok(Response::from_data(Vec::new()).with_status_code(204))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::definition::mcp::Entry;

    #[test]
    fn a_global_server_without_a_login_takes_the_vault_login_for_its_url() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("mcp-credentials.json"),
            r#"{"credentials":[{"id":"mcpc-1","label":"a","kind":"oauth","match":"https://artifacts.example/mcp"}]}"#,
        )
        .unwrap();
        let definition = value!({"name":"artifacts","url":"https://Artifacts.example/mcp"});
        let (name, server) = server(definition.as_object().unwrap().clone()).unwrap();
        let entry = Entry {
            source: "global",
            module: None,
            server,
        };
        let entries = BTreeMap::from([(name, entry)]);
        let plan = crate::launch::mcp::bindings::apply(home.path(), home.path(), entries, None)
            .unwrap()
            .unwrap();
        assert_eq!(plan["bridges"]["artifacts"]["credential"], "mcpc-1");
    }
}

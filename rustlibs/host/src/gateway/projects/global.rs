//! Global packages: MCP servers and packages every new chat loads, outside any project.
//! Rows live in the replicated `mesh_settings` table, one per item and one per item and target, so
//! edits of different targets on two machines merge. The gateway writes the local account's live
//! items to `global-packages.json`, which launches read.
use super::{checkout, *};
use crate::cli::definition::{self, lock::Lock, mcp::settings as mcp_settings};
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
const SECRET: Failure = (
    400,
    "Don't put secrets here. Use a ${VAR} reference or a Vault login.",
);
const BAD_SERVER: Failure = (
    400,
    "a server needs a name of letters, numbers, hyphens or underscores and either a command or an http(s) URL",
);
const BAD_SCOPE: Failure = (
    400,
    "scope must be *, an owner such as github.com/acme, or a project key",
);
const UNRESOLVED: Failure = (
    502,
    "Couldn't fetch that package. Check the source and this machine's GitHub access.",
);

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
        let summary = if self.kind == "mcp" {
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

/// A folder without a remote belongs to no owner.
fn owner_of(key: &str) -> Option<&str> {
    (!key.starts_with("local:") && !key.starts_with("dir:"))
        .then(|| key.rsplit_once('/').map(|(owner, _)| owner))
        .flatten()
}

/// The `global-packages.json` items that load in `workspace`, weakest first so a later one wins a
/// name: the project's scope beats the owner's, which beats everywhere; then the newer item.
pub(crate) fn applying(home: &Path, workspace: &Path) -> Vec<Value> {
    if std::env::var_os("CI").is_some_and(|ci| !ci.is_empty()) {
        return Vec::new();
    }
    let Some(mut file) = std::fs::read(home.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Vec::new();
    };
    let Value::Array(items) = file["packages"].take() else {
        return Vec::new();
    };
    // Only a folder without a remote is keyed by this machine's node ID, which state holds.
    let local = items.iter().any(|item| {
        item["scopes"].as_object().is_some_and(|scopes| {
            scopes
                .keys()
                .any(|key| key.starts_with("local:") || key.starts_with("dir:"))
        })
    });
    let node = local
        .then(|| {
            let library = libraries::load_pinned("db").ok()?;
            let mut db = crate::state::bootstrap::open(home, &library).ok()?;
            mesh::node_id(&mut db).ok()
        })
        .flatten()
        .unwrap_or_default();
    let key = checkout::key(workspace, &node);
    let targets = [
        key.as_deref(),
        key.as_deref().and_then(owner_of),
        Some(EVERYWHERE),
    ];
    let mut applying: Vec<_> = items
        .into_iter()
        .filter_map(|item| {
            let (width, on) = targets.iter().enumerate().find_map(|(width, target)| {
                Some((width, item["scopes"].get((*target)?)?.as_bool()?))
            })?;
            let rank = (
                std::cmp::Reverse(width),
                item["created_at"].as_i64().unwrap_or_default(),
            );
            on.then_some((rank, item))
        })
        .collect();
    applying.sort_by_key(|(rank, _)| *rank);
    applying.into_iter().map(|(_, item)| item).collect()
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

/// Brings `global-packages.json` up to date with the account bound to this machine. A change
/// downloads the pinned packages beside the caller.
pub(in crate::gateway) fn write_file(db: &mut Handle, home: &Path) -> Result<(), Failure> {
    // Handlers and resolve threads both write; the later read must be the later write.
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut items = match lifecycle::local_account(db)? {
        Some(account) => load(db, &account.email)?,
        None => Vec::new(),
    };
    items.retain(|item| item.removed_at == 0);
    let path = home.join(FILE);
    if items.is_empty()
        && path
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(());
    }
    let entries: Vec<_> = items.iter().map(Item::entry).collect();
    let bytes = serde_json::to_vec_pretty(&value!({"packages": entries})).map_err(|_| FAILED)?;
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

/// Downloads and verifies what the pins name and this machine lacks, so a launch finds it cached.
fn prefetch(home: PathBuf, locks: Vec<Value>) {
    let locks: Vec<_> = locks
        .into_iter()
        .filter(|lock| lock["packages"].as_array().is_some_and(|p| !p.is_empty()))
        .collect();
    if locks.is_empty() {
        return;
    }
    let fail = |home: &Path, reason: &str| {
        if let Ok(logs) = obs::runtime::Runtime::start(home) {
            super::super::replication::failure(&logs, "gateway.global_prefetch", reason);
        }
    };
    let worker = {
        let home = home.clone();
        move || {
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
                    fail(&home, &reason);
                }
            }
        }
    };
    if std::thread::Builder::new()
        .name("global-prefetch".into())
        .spawn(worker)
        .is_err()
    {
        fail(&home, "start package prefetch failed");
    }
}

/// The `pack.lock` `ap add SPEC` writes, resolved in a throwaway folder so no project is touched.
fn resolve(home: &Path, spec: &str, update: bool) -> Result<Lock, Failure> {
    let folder = tempfile::tempdir().map_err(|_| FAILED)?;
    let root = checkout::canonical(folder.path()).map_err(|_| FAILED)?;
    let edit = |action: &str, spec: &str| {
        definition::edit_dependency(home, &root, &root, action, spec).map_err(|_| UNRESOLVED)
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

/// Checks a `[mcp.servers.NAME]` definition with its name and refuses literal secrets.
fn server(mut server: Map<String, Value>) -> Result<(String, Value), Failure> {
    let name = server.remove("name");
    let name = name
        .as_ref()
        .and_then(Value::as_str)
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
        .ok_or(BAD_SERVER)?;
    let reference =
        regex_lite::Regex::new(r"^(?:(?:Bearer|Basic|Token) )?\$\{[A-Za-z_][A-Za-z0-9_]*\}$")
            .map_err(|_| FAILED)?;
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
                    return Err(SECRET);
                }
                matches!(url.scheme(), "http" | "https") && url.host_str().is_some()
            }
            "env" | "headers" => {
                let values = field.as_object().ok_or(BAD_SERVER)?;
                if !values.values().all(is_reference) {
                    return Err(SECRET);
                }
                remote == (key == "headers")
            }
            "oauth" => {
                let values = field.as_object().ok_or(BAD_SERVER)?;
                if values.iter().any(|(key, value)| {
                    key.to_ascii_lowercase().contains("secret") && !is_reference(value)
                }) {
                    return Err(SECRET);
                }
                remote
            }
            _ => false,
        };
        if !valid {
            return Err(BAD_SERVER);
        }
    }
    if !remote && !server.contains_key("command") {
        return Err(BAD_SERVER);
    }
    Ok((name.to_owned(), server.into()))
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
            let owner = owner_of(&key).map(str::to_owned);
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
    match input.server {
        Some(definition) if item.spec.is_empty() => {
            (item.name, item.server) = server(definition)?;
            item.kind = "mcp".into();
        }
        // A folder path would become a dependency on files only this machine has.
        None if !Path::new(&item.spec).is_absolute()
            && !item.spec.starts_with(['.', '/', '\\', '~'])
            && !item.spec.split(['/', '\\']).any(|part| part == "..")
            && definition::github::Source::from_spec(&item.spec).is_ok() => {}
        _ => {
            return Err((
                400,
                "send either a GitHub source such as owner/repo or an MCP server",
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
        write_file(db, home)?;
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
    Ok(Box::new(move |db, home| {
        let mut pinned = item;
        if input.update {
            pin_item(home, &mut pinned, true)?;
        }
        let item = transaction(db, true, |db| {
            // Another request may have changed the item while this one resolved.
            let mut item = find(load(db, &email)?, &id)?;
            if input.update {
                (item.kind, item.name, item.lock) = (pinned.kind, pinned.name, pinned.lock);
            }
            if let Some(login) = input.login {
                item.login = login;
            }
            if input.removed == Some(false) && item.removed_at > 0 {
                item.removed_at = 0;
                if load(db, &email)?.iter().any(|other| item.duplicates(other)) {
                    return Err(DUPLICATE);
                }
            }
            save(db, &email, &item)?;
            purge(db, &email)?;
            Ok(item)
        })?;
        write_file(db, home)?;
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
    write_file(g.db, g.archive.home)?;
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
    write_file(g.db, g.archive.home)?;
    Ok(Response::from_data(Vec::new()).with_status_code(204))
}

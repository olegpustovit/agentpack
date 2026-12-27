use super::*;
use crate::gateway::credentials::mcp::{login_url, validate_project_login};
use pack::journal::Journal;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const GONE: Failure = (
    409,
    "This removal can no longer be undone. Install the item again.",
);

// The journal can contain private server definitions. Keep it in memory only, until
// Undo succeeds, the project's 21st removal evicts it, or this gateway exits.
static HISTORY: Mutex<BTreeMap<PathBuf, VecDeque<Arc<Removal>>>> = Mutex::new(BTreeMap::new());

struct Removal {
    before: Journal,
    removed: Pending,
}

pub(super) struct Pending {
    id: String,
    after: Option<String>,
    module: Option<String>,
    servers: Vec<String>,
    logins: BTreeMap<String, String>,
}

fn manifest(data: &Option<Vec<u8>>) -> Result<Value, Failure> {
    let source = std::str::from_utf8(data.as_deref().unwrap_or_default()).map_err(|_| FAILED)?;
    crate::cli::definition::document::decode_toml(source).map_err(|_| FAILED)
}

pub(super) fn removed(
    edit: &Edit<'_>,
    home: &Path,
    workspace: &Path,
    before: &Journal,
    after: &Snapshot,
    changes: &mut BTreeMap<String, String>,
) -> Result<Option<Pending>, Failure> {
    let mut logins = BTreeMap::new();
    let mut servers = Vec::new();
    let mut module = None;
    let exact = match edit {
        Edit::Remove(name) => {
            module = Some((*name).to_owned());
            true
        }
        Edit::Add(add, _, Some(settings)) if !settings.remove_mcp.is_empty() => {
            let old = manifest(&before.manifest)?;
            let new = manifest(&after.manifest)?;
            let mut urls = BTreeSet::new();
            for name in &settings.remove_mcp {
                let Some(server) = old["mcp"]["servers"].get(name) else {
                    continue;
                };
                if new["mcp"]["servers"].get(name).is_some() {
                    continue;
                }
                servers.push(name.clone());
                if let Some(url) = server["url"].as_str().and_then(|s| login_url(s).ok()) {
                    urls.insert(url);
                }
            }
            if servers.is_empty() {
                return Ok(None);
            }
            if !urls.is_empty() {
                let file = checkout::state_dir(home, &before.project).join("mcp-logins.json");
                let (_, saved) = mcp_bindings::read::<String>(&file)?;
                logins = saved
                    .into_iter()
                    .filter(|(url, _)| urls.contains(url))
                    .collect();
                // A URL binding is shared with any other server using that address.
                for entry in
                    mcp_settings::project_entries(home, workspace, &before.project)?.values()
                {
                    if let Some(url) = entry.server["url"].as_str().and_then(|s| login_url(s).ok())
                    {
                        urls.remove(&url);
                    }
                }
                for url in urls {
                    if logins.contains_key(&url) {
                        changes.entry(url).or_default();
                    }
                }
            }
            add.is_empty()
                && settings.servers.is_empty()
                && settings.rename_mcp.is_empty()
                && settings.mcp_enabled.is_empty()
        }
        _ => return Ok(None),
    };
    Ok(Some(Pending {
        id: crate::gateway::sessions::start::random_hex(16)?,
        after: exact.then(|| after.digest(&before.project, "undo")),
        module,
        servers,
        logins,
    }))
}

impl Pending {
    pub(super) fn remember(self, before: Journal) -> String {
        let mut history = HISTORY.lock().unwrap();
        let project = history.entry(before.project.clone()).or_default();
        if project.len() == 20 {
            project.pop_front();
        }
        let id = self.id.clone();
        project.push_back(Arc::new(Removal {
            before,
            removed: self,
        }));
        id
    }
}

pub(super) fn forget(root: &Path, id: &str) {
    let mut history = HISTORY.lock().unwrap();
    if let Some(project) = history.get_mut(root) {
        project.retain(|entry| entry.removed.id != id);
        if project.is_empty() {
            history.remove(root);
        }
    }
}

pub(super) fn restore(
    db: &mut Handle,
    home: &Path,
    workspace: &Path,
    root: &Path,
    id: &str,
    owner: Option<&str>,
) -> Result<Vec<mcp_bindings::Change>, Failure> {
    let entry = HISTORY
        .lock()
        .unwrap()
        .get(root)
        .and_then(|entries| entries.iter().find(|r| r.removed.id == id))
        .cloned()
        .ok_or(GONE)?;
    let mut bindings = Vec::new();
    if !entry.removed.servers.is_empty() {
        let owner = owner.ok_or(GONE)?;
        if !entry.removed.logins.is_empty() {
            let (_, current) = mcp_bindings::read::<String>(
                &checkout::state_dir(home, root).join("mcp-logins.json"),
            )?;
            for (url, login) in &entry.removed.logins {
                if current.get(url).is_some_and(|id| id != login) {
                    return Err(GONE);
                }
                validate_project_login(db, owner, url, login).map_err(|_| GONE)?;
            }
            bindings = mcp_bindings::prepare(home, root, &entry.removed.logins, &BTreeMap::new())?;
        }
    }
    if entry
        .removed
        .after
        .as_ref()
        .is_some_and(|digest| Snapshot::read(root).is_ok_and(|s| &s.digest(root, "undo") == digest))
    {
        entry.before.restore()?;
    } else {
        crate::cli::definition::package::undo::merge(
            home,
            workspace,
            root,
            entry.before.manifest.as_deref().ok_or(GONE)?,
            entry.before.lock.as_deref(),
            entry.removed.module.as_deref(),
            &entry.removed.servers,
        )?;
    }
    Ok(bindings)
}

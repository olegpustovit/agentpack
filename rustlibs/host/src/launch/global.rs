//! Global packages: the person's MCP servers, plugins and skills for every project, written by the
//! gateway to `$AGENTPACK_HOME/global-packages.json` and merged in memory below each project's own.
use crate::{cli::definition::lock::Package, gateway::projects::checkout};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{cell::Cell, cmp::Reverse, collections::BTreeMap, path::Path, sync::OnceLock};

pub(crate) const FILE: &str = "global-packages.json";

#[derive(Default, Deserialize)]
#[serde(default)]
struct Index {
    /// This machine's mesh node ID, to tell its `local:` targets from another machine's.
    node: String,
    packages: Vec<Item>,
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

/// What applies to one workspace, highest precedence first.
#[derive(Clone, Default)]
pub(crate) struct Set {
    pub(crate) packages: Vec<Package>,
    pub(crate) servers: Vec<(String, Value)>,
    pub(crate) records: Vec<Value>,
    /// Absent when nothing applies, so fingerprints stay as they are without global packages.
    pub(crate) digest: Option<String>,
}

thread_local!(static IGNORED: Cell<bool> = const { Cell::new(false) });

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

pub(crate) fn load(home: &Path, workspace: &Path) -> Result<Set, String> {
    if IGNORED.get() {
        return Ok(Set::default());
    }
    // A running chat keeps the set it started with; a session worker serves one chat.
    static STARTED: OnceLock<Set> = OnceLock::new();
    let worker = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "session-worker");
    keep(worker.then_some(&STARTED), || read(home, workspace))
}

fn keep(
    cell: Option<&OnceLock<Set>>,
    read: impl FnOnce() -> Result<Set, String>,
) -> Result<Set, String> {
    match cell {
        Some(cell) => match cell.get() {
            Some(set) => Ok(set.clone()),
            None => {
                let set = read()?;
                Ok(cell.get_or_init(|| set).clone())
            }
        },
        None => read(),
    }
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

fn read(home: &Path, workspace: &Path) -> Result<Set, String> {
    let path = home.join(FILE);
    let Some(bytes) = super::files::read_regular(&path)? else {
        return Ok(Set::default());
    };
    let index: Index = serde_json::from_slice(&bytes)
        .map_err(|_| format!("invalid global packages file at {}", path.display()))?;
    if index.packages.is_empty() {
        return Ok(Set::default());
    }
    let canonical = |path: &Path| checkout::canonical(path).unwrap_or_else(|_| path.to_owned());
    let workspace = canonical(workspace);
    // Crew thread turns run in the agent's own folder and get none; Builds run in projects.
    if workspace.starts_with(canonical(&home.join("crew"))) {
        return Ok(Set::default());
    }
    // Git is read only when some item targets an owner or a project.
    let repo = index
        .packages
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
    // The key minus the repository; a bare `host/repo` has no owner.
    let owner = origin
        .as_deref()
        .and_then(|origin| origin.rsplit_once('/'))
        .map(|(owner, _)| owner)
        .filter(|owner| owner.contains('/'));
    let common = repo.as_ref().map(|repo| canonical(repo.common_dir()));
    let mut items: Vec<_> = index
        .packages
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
    select(items.into_iter().map(|(_, item)| item))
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
    (node.is_empty() || owner == node)
        && match common {
            Some(common) => !folder && common == Path::new(path),
            None => folder && workspace.starts_with(path),
        }
}

fn select(items: impl Iterator<Item = Item>) -> Result<Set, String> {
    let mut set = Set::default();
    let mut hash = Sha256::new();
    let mut any = false;
    for mut item in items {
        any = true;
        let record = (
            &item.kind,
            &item.name,
            &item.server,
            &item.lock,
            &item.login,
        );
        hash.update(serde_json::to_vec(&record).map_err(|error| error.to_string())?);
        let pins = Option::<Pins>::deserialize(&item.lock)
            .map_err(|_| format!("global package {:?} has an invalid lock", item.name))?
            .unwrap_or_default();
        set.records
            .extend(pins.mcp_servers.into_iter().map(|mut record| {
                // Accept both pack.lock's spelling and the decoded one.
                for (written, read) in [
                    ("allow_unpinned", "allowUnpinned"),
                    ("tree_digest", "treeDigest"),
                ] {
                    if let Some(value) = record
                        .as_object_mut()
                        .and_then(|record| record.remove(written))
                    {
                        record[read] = value;
                    }
                }
                record
            }));
        for package in pins.packages {
            if !set
                .packages
                .iter()
                .any(|other| other.module == package.module)
            {
                set.packages.push(package);
            }
        }
        if item.kind == "mcp"
            && (item.server["command"].is_string() || item.server["url"].is_string())
            && !set.servers.iter().any(|(name, _)| *name == item.name)
        {
            if !item.login.is_empty() {
                item.server["credential"] = item.login.into();
            }
            set.servers.push((item.name, item.server));
        }
    }
    set.digest = any.then(|| crate::pm::frozen::provenance::hex(&hash.finalize()));
    Ok(set)
}

#[cfg(test)]
mod tests;

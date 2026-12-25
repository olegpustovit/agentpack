use super::{checkout, pack::journal, *};
use crate::{
    cli::definition::mcp::{Entry, settings::{self, PluginLogin}},
    gateway::credentials::mcp,
};
use serde::de::DeserializeOwned;
use std::{collections::BTreeMap, io, path::PathBuf};

const FAILED: Failure = (500, "gateway operation failed");

pub(super) fn validate(
    db: &mut Handle,
    call: &Call,
    urls: &mut BTreeMap<String, String>,
    plugins: &mut BTreeMap<String, PluginLogin>,
) -> Result<(), Failure> {
    if urls.is_empty() && plugins.is_empty() {
        return Ok(());
    }
    let account = super::super::credentials::require_enabled_account(db, call)?;
    for (url, id) in std::mem::take(urls) {
        let canonical = mcp::validate_project_login(db, &account.email, &url, &id)?;
        if urls
            .insert(canonical, id.clone())
            .is_some_and(|old| old != id)
        {
            return Err((400, "conflicting logins for the same MCP URL"));
        }
    }
    for (name, login) in plugins {
        if name.is_empty() || login.module.is_empty() {
            return Err((400, "a plugin and its MCP server name are required"));
        }
        login.url = mcp::validate_project_login(db, &account.email, &login.url, &login.credential)?;
    }
    Ok(())
}

pub(super) fn for_started_plugins(
    db: &mut Handle,
    home: &Path,
    workspace: &Path,
    definition: &Path,
    account: &str,
    before: &BTreeMap<String, Entry>,
) -> Result<BTreeMap<String, PluginLogin>, Failure> {
    let mut logins = BTreeMap::new();
    if !lifecycle::local_account(db).is_ok_and(|bound| bound.is_some_and(|user| user.email == account)) {
        return Ok(logins);
    }
    let after = settings::project_entries(home, workspace, definition)?;
    let (_, existing) = read::<PluginLogin>(&checkout::state_dir(home, definition).join("mcp-plugin-logins.json"))?;
    let credentials = mcp::credential_choices(db, account)?;
    for (name, entry) in after {
        let (Some(module), Some(url)) = (entry.module.as_ref(), settings::plugin_login_url(&entry)) else {
            continue;
        };
        if before.get(&name).is_some_and(|old| old.module.as_ref() == Some(module))
            || existing.get(&name).is_some_and(|login| &login.module == module && login.url == url)
        {
            continue;
        }
        // Use the same default as staging unless the project has selected a login.
        if let Some(login) = credentials.iter()
            .find(|login| login.kind != "env" && login.match_url == url)
        {
            if !mcp::load_mcp_approvals(db, &login.id)?.contains(module) {
                logins.insert(name, PluginLogin { module: module.clone(), url, credential: login.id.clone() });
            }
        }
    }
    Ok(logins)
}

pub(super) struct Change {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

pub(super) fn prepare(
    home: &Path,
    definition: &Path,
    urls: &BTreeMap<String, String>,
    plugins: &BTreeMap<String, PluginLogin>,
) -> Result<Vec<Change>, Failure> {
    let state = checkout::state_dir(home, definition);
    let mut changes = Vec::new();
    if !urls.is_empty() {
        let path = state.join("mcp-logins.json");
        let (before, mut data) = read::<String>(&path)?;
        for (url, id) in urls {
            if id.is_empty() {
                data.remove(url);
            } else {
                data.insert(url.clone(), id.clone());
            }
        }
        prepare_file(&mut changes, path, before, data)?;
    }
    if !plugins.is_empty() {
        let path = state.join("mcp-plugin-logins.json");
        let (before, mut data) = read::<PluginLogin>(&path)?;
        data.extend(
            plugins
                .iter()
                .map(|(name, login)| (name.clone(), login.clone())),
        );
        prepare_file(&mut changes, path, before, data)?;
    }
    Ok(changes)
}

pub(super) fn read<T: DeserializeOwned>(
    path: &Path,
) -> Result<(Option<Vec<u8>>, BTreeMap<String, T>), Failure> {
    let before = match checkout::metadata(path, BODY_LIMIT as u64) {
        Ok(data) => Some(data),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err(FAILED),
    };
    let map = before
        .as_deref()
        .map(serde_json::from_slice::<Option<BTreeMap<String, T>>>)
        .transpose()
        .map_err(|_| FAILED)?
        .flatten()
        .unwrap_or_default();
    Ok((before, map))
}

fn prepare_file<T: Serialize>(
    changes: &mut Vec<Change>,
    path: PathBuf,
    before: Option<Vec<u8>>,
    data: BTreeMap<String, T>,
) -> Result<(), Failure> {
    let after = if data.is_empty() {
        None
    } else {
        let mut bytes = serde_json::to_vec_pretty(&data).map_err(|_| FAILED)?;
        bytes.push(10);
        Some(bytes)
    };
    if after != before {
        changes.push(Change {
            path,
            before,
            after,
        });
    }
    Ok(())
}

pub(super) fn apply(changes: &[Change]) -> Result<(), Failure> {
    for (index, change) in changes.iter().enumerate() {
        if let Err(failure) = write(&change.path, &change.after) {
            restore(&changes[..=index])?;
            return Err(failure);
        }
    }
    Ok(())
}

pub(super) fn restore(changes: &[Change]) -> Result<(), Failure> {
    let mut result = Ok(());
    for change in changes.iter().rev() {
        if let Err(error) = write(&change.path, &change.before) {
            result = Err(error);
        }
    }
    result
}

fn write(path: &Path, data: &Option<Vec<u8>>) -> Result<(), Failure> {
    if let Some(data) = data {
        journal::publish(path, data, 0o600)
    } else if lifecycle::regular(path).map_err(|_| FAILED)? {
        journal::remove(path)
    } else {
        Ok(())
    }
}

use super::*;
use crate::cli::definition::{libraries, mcp, mode::Selector};
use toml_edit::{DocumentMut, Item};

type Error = (u16, &'static str);
const FAILED: Error = (500, "Could not restore the project definition.");
const CHANGED: Error = (409, "The project changed. Install the item again.");

// A later edit must survive Undo. Merge only the removed entries and their selectors,
// then let the normal resolver determine which transitive packages are still needed.
pub(crate) fn merge(
    home: &Path,
    workspace: &Path,
    root: &Path,
    manifest: &[u8],
    saved_lock: Option<&[u8]>,
    module: Option<&str>,
    servers: &[String],
) -> Result<(), Error> {
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| FAILED)?;
    let before = std::str::from_utf8(manifest)
        .map_err(|_| FAILED)?
        .parse::<DocumentMut>()
        .map_err(|_| FAILED)?;
    let path = root.join(MANIFEST);
    let mut doc = read(&path)
        .map_err(|_| FAILED)?
        .ok_or(CHANGED)?
        .parse::<DocumentMut>()
        .map_err(|_| CHANGED)?;
    if let Some(module) = module {
        let (key, entry) = before
            .get("dependencies")
            .and_then(Item::as_table_like)
            .and_then(|deps| {
                deps.iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(module))
            })
            .ok_or(CHANGED)?;
        let deps = mcp::settings::table(doc.as_table_mut(), "dependencies")?;
        if deps.iter().any(|(name, _)| name.eq_ignore_ascii_case(key)) {
            return Err(CHANGED);
        }
        deps.insert(key, entry.clone());
    } else {
        let mcp = mcp::settings::table(doc.as_table_mut(), "mcp")?;
        for name in servers {
            let table = mcp::settings::table(mcp, "servers")?;
            if table.iter().any(|(key, _)| key.eq_ignore_ascii_case(name)) {
                return Err(CHANGED);
            }
            table.insert(name, before["mcp"]["servers"][name].clone());
            if let Some(enabled) = before["mcp"].get("enabled").and_then(|m| m.get(name)) {
                mcp::settings::table(mcp, "enabled")?.insert(name, enabled.clone());
            }
        }
    }
    if let Some(modes) = before.get("modes").and_then(Item::as_table_like) {
        for (name, old) in modes.iter() {
            let Some(mode) = doc.get_mut("modes").and_then(|m| m.get_mut(name)) else {
                continue;
            };
            for field in ["enable", "disable"] {
                let Some(list) = old.get(field).and_then(Item::as_array) else {
                    continue;
                };
                for (index, item) in list.iter().enumerate() {
                    let raw = item.as_str().ok_or(CHANGED)?;
                    let removed = match Selector::parse(raw) {
                        Ok(Selector::Package(id, _)) => {
                            module.is_some_and(|m| id.eq_ignore_ascii_case(m))
                        }
                        Ok(Selector::Mcp(name)) => servers.contains(&name),
                        _ => false,
                    };
                    if !removed {
                        continue;
                    }
                    if mode.get(field).is_none() {
                        mode[field] = toml_edit::value(toml_edit::Array::new());
                    }
                    let array = mode[field].as_array_mut().ok_or(CHANGED)?;
                    if !array.iter().any(|v| v.as_str() == Some(raw)) {
                        array.insert(index.min(array.len()), raw);
                    }
                }
            }
        }
    }
    let text = doc.to_string();
    let project = decode_manifest(&mut pm, &text, base(root)).map_err(|_| CHANGED)?;
    let mut lock = lock::load(&mut pm, root).map_err(|_| CHANGED)?;
    if let Some(current) = &mut lock {
        let previous = match saved_lock {
            Some(bytes) => lock::load_text(
                &mut pm,
                &root.join(LOCK),
                std::str::from_utf8(bytes).map_err(|_| FAILED)?,
            )
            .map_err(|_| FAILED)?,
            None => Lock::default(),
        };
        if let Some(module) = module {
            for old in previous.packages {
                if let Some(pkg) = current.packages.iter().find(|p| p.module == old.module) {
                    if old.module.eq_ignore_ascii_case(module) && old.commit != pkg.commit {
                        return Err(CHANGED);
                    }
                } else {
                    current.packages.push(old);
                }
            }
            let base = crate::gateway::projects::pack::path_base(home, root, workspace);
            let packages = resolve(
                &mut pm,
                home,
                base,
                &project,
                current,
                false,
                Refresh::Cached,
                false,
                true,
                &[],
                &mut github::Client::new(home),
            )
            .map_err(|_| CHANGED)?;
            if packages.iter().any(|p| {
                current
                    .packages
                    .iter()
                    .any(|old| old.module == p.module && old.commit != p.commit)
            }) {
                return Err(CHANGED);
            }
            current.packages = packages;
        } else {
            for pkg in &current.packages {
                verify(&mut pm, home, pkg).map_err(|_| FAILED)?;
            }
        }
        current.mcp_servers.extend(previous.mcp_servers);
        current.mcp_servers = mcp::records(
            mcp::entries(home, workspace, current, &project),
            std::mem::take(&mut current.mcp_servers),
            mcp::Pin::default(),
        )
        .map_err(|_| FAILED)?;
    } else if saved_lock.is_some() {
        return Err(CHANGED);
    }
    atomic(&path, &text).map_err(|_| FAILED)?;
    if let Some(lock) = lock {
        lock.save(root).map_err(|_| FAILED)?;
    }
    Ok(())
}

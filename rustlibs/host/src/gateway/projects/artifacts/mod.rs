use super::{checkout, library::saved, pack, packages, protected, snapshot, *};
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};

pub(super) mod inventory;
mod git;
#[cfg(unix)]
mod transaction;
#[cfg(unix)]
mod worktree;
pub(in crate::gateway) mod moves;
pub(super) mod tree;
const FAILED: Failure = (500, "gateway operation failed");
pub(super) const UNKNOWN: Failure = (404, "Choose a known project checkout.");

pub(super) fn known_checkout(g: &mut Gateway, call: &Call, directory: &str) -> Result<PathBuf, Failure> {
    let raw = Path::new(directory);
    if !raw.is_absolute() || protected::background_read_blocked(raw) || !known_project_directory(g, call, raw)?
    {
        return Err(UNKNOWN);
    }
    let checkout = checkout::canonical(raw).map_err(|_| UNKNOWN)?;
    if checkout::definition(&checkout).0 != Some(checkout.as_path()) {
        return Err(UNKNOWN);
    }
    Ok(checkout)
}

pub(super) fn folder_key(checkout: &Path) -> Result<String, Failure> {
    let folder = folder_identity(checkout).ok_or(UNKNOWN)?;
    Ok(snapshot::sha256(
        format!("{}\0{folder}", checkout.display()).as_bytes(),
    ))
}

pub(super) fn artifact_result(
    g: &Gateway,
    status: u16,
    code: &str,
    message: &str,
) -> Result<Reply, Failure> {
    let trace = g.logs.hook.current.borrow();
    let mut trace = trace.lock().unwrap();
    trace.fail(code);
    let mut body = serde_json::json!({"code":code,"message":message});
    if !trace.trace_id.is_empty() {
        body["trace_id"] = trace.trace_id.clone().into();
    }
    Ok(super::json(body)?.with_status_code(status))
}

pub(in crate::gateway) fn list(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    if !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    let directory = call.arg("directory").unwrap_or_default();
    let checkout = match known_checkout(g, call, directory) {
        Ok(checkout) => checkout,
        Err(UNKNOWN) => return artifact_result(g, 404, "unknown_folder", UNKNOWN.1),
        Err(failure) => return Err(failure),
    };
    let items = inventory::discover(&checkout)?;
    let node = mesh::node_id(g.db)?;
    let key = checkout::key(&checkout, &node).ok_or(UNKNOWN)?;
    let identity = folder_key(&checkout)?;
    let mut saved_items = BTreeMap::<String, Vec<saved::Use>>::new();
    for (offer, revision) in saved::heads(g.db)? {
        if revision.source_node != node
            || Path::new(&revision.project) != checkout
            || revision.saved_package.checkout != identity
        {
            continue;
        }
        for item in revision.saved_package.items {
            saved_items.entry(item.id).or_default().push(saved::Use {
                id: offer.id.clone(),
                name: offer.name.clone(),
                revision: offer.revision.clone(),
                content_hash: item.content_hash,
            });
        }
    }
    let locked = (|| {
        let definition = packages::definition(g.archive.home, &checkout, &node)?;
        let path = definition.join("pack.lock");
        let Some(data) = packages::read_optional(&path)? else { return Ok(crate::cli::definition::lock::Lock::default()); };
        let text = std::str::from_utf8(&data).map_err(|_| FAILED)?;
        let mut pm = libraries::load_pinned("pm").and_then(|lib| lib.allocate()).map_err(|_| FAILED)?;
        crate::cli::definition::lock::load_text(&mut pm, &path, text).map_err(|_| FAILED)
    })();
    let (mut duplicates, complete) = locked.as_ref().map_or_else(
        |_| (BTreeMap::new(), false),
        |lock| inventory::duplicates(g.archive.home, &lock.packages, &items),
    );
    let allowed = allow_extract(g.db, g.archive.home, &checkout, &node, &key)?;
    #[cfg(target_os = "macos")]
    if allowed && !items.is_empty() {
        moves::warm_renderers();
    }
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let saved = saved_items
            .remove(&item.id)
            .unwrap_or_default()
            .into_iter()
            .map(|offer| {
                serde_json::json!({
                    "id":offer.id,"name":offer.name,"revision":offer.revision,
                    "state": if item.content_hash == offer.content_hash {"saved"} else {"changed"}
                })
            })
            .collect::<Vec<_>>();
        let matches = duplicates.remove(&item.id).unwrap_or_default();
        let mut value = serde_json::to_value(item).map_err(|_| FAILED)?;
        value["duplicates"] = serde_json::json!(matches);
        value["saved"] = serde_json::json!(saved);
        result.push(value);
    }
    let extraction = if allowed {
        serde_json::json!({"allowed":true})
    } else {
        serde_json::json!({"allowed":false,"reason":"move_unavailable"})
    };
    let mut value =
        serde_json::json!({"directory":directory,"items":result,"extraction":extraction});
    #[cfg(unix)]
    if let Ok(lock) = locked {
        let pins = lock.packages;
        if !pins.is_empty() {
            let receipts = transaction::receipts(g.archive.home, &checkout)?;
            let extracted = receipts.iter().filter(|receipt| pins.iter().any(|pin| receipt.package["module"] == pin.module)).map(|receipt| {
                serde_json::json!({"id":receipt.receipt,"module":receipt.package["module"],"name":receipt.package["name"],
                    "revision":receipt.package["revision"],"paths":receipt.paths(),"content_hash":receipt.package["content_hash"]})
            }).collect::<Vec<_>>();
            if !extracted.is_empty() {
                #[cfg(target_os = "macos")]
                if allowed {
                    moves::warm_renderers();
                }
                value["extracted"] = serde_json::json!(extracted);
            }
        }
    }
    if !complete {
        value["duplicate_check"] = "incomplete".into();
    }
    super::json(value)
}

fn allow_extract(
    db: &mut Handle,
    home: &Path,
    root: &Path,
    node: &str,
    key: &str,
) -> Result<bool, Failure> {
    if !root
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|info| info.is_dir())
    {
        return Ok(false);
    }
    let (_, repo) = checkout::definition(root);
    let definition = packages::definition(home, root, node)?;
    let folded = checkout::folded_root(home, key);
    if definition != root && definition != folded {
        return Ok(false);
    }
    let trees = checkout::git(root, &["worktree", "list", "--porcelain", "-z"]);
    if trees
        .as_deref()
        .is_none_or(|value| checkout::worktrees(value).count() != 1)
    {
        return Ok(false);
    }
    if repo.is_some() {
        return Ok(true);
    }
    let elsewhere = integer_query(
        db,
        b"SELECT EXISTS(SELECT 1 FROM sessions WHERE project_key=?1 AND node_id<>?2)",
        &[&text_param(key), &text_param(node)],
    )
    .map_err(|_| FAILED)?;
    let state = pack::status(db, home, key, root)?;
    Ok(elsewhere == Some(0)
        && pack::checkouts(db, root, node, key)?.len() == 1
        && state.location != "repo"
        && state.heads.len() <= 1
        && pack::moves::clean_mirror(&folded).is_ok())
}

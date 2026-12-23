use super::*;
use crate::gateway::projects::{checkout, pack, snapshot::Snapshot};
use crate::cli::definition;
use pack::journal::{self, CHANGED, Journal};
use std::{path::PathBuf, sync::Mutex, time::{Duration, Instant}};

/// The restore check right after this reports whatever is still missing.
fn fetch(home: &Path, root: &Path, lock: &str) {
    const RETRY: Duration = Duration::from_secs(600);
    static FAILED: Mutex<BTreeMap<PathBuf, Instant>> = Mutex::new(BTreeMap::new());
    if std::env::var("AGENTPACK_ACTIVE_PROBES").as_deref() == Ok("0")
        || FAILED.lock().unwrap().get(root).is_some_and(|at| at.elapsed() < RETRY)
    {
        return;
    }
    let fetched = libraries::load_pinned("pm").and_then(|lib| lib.allocate()).and_then(|mut pm| {
        let lock = definition::lock::load_text(&mut pm, &root.join("pack.lock"), lock).map_err(|error| error.message)?;
        definition::fetch_missing(&mut pm, home, &lock)
    });
    if fetched.is_err() {
        FAILED.lock().unwrap().insert(root.to_owned(), Instant::now());
    }
}

pub(super) fn reconcile(
    db: &mut Handle,
    home: &Path,
    node: &str,
    id: &str,
    changed: &mut Vec<std::path::PathBuf>,
) -> Result<(), Failure> {
    let mut keys = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT key FROM project_packs WHERE agentpack_id=? AND location IN ('agentpack','repo') ORDER BY key",
        &[&text_param(id)],
        1,
        |row| {
            keys.push(db_string(row)?);
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    let other_node = |key: &str| {
        key.strip_prefix("local:")
            .and_then(|tail| tail.split_once(':'))
            .is_some_and(|(owner, _)| owner != node)
    };
    let mut work = Vec::new();
    for key in keys.into_iter().filter(|key| !other_node(key)) {
        let root = checkout::folded_root(home, &key);
        pack::private_dir(&root).map_err(|_| UNAVAILABLE)?;
        let lock = checkout::lock_definition(home, &root, true).map_err(|_| CHANGED)?;
        let path = checkout::journal_path(home, &root);
        if let Some(interrupted) = Journal::read(&path, &root)? {
            if interrupted.is_pack_move() {
                return Err(CHANGED);
            }
            interrupted.restore()?;
            journal::remove(&path)?;
        }
        let parent = pack::moves::preserve_mirror(db, &root, node, id)?;
        work.push((root, path, parent, lock));
    }
    merge_heads(db, id)?;
    if work.is_empty() {
        return Ok(());
    }
    let pack = rename::agentpack(db, id)?;
    let [head] = pack.heads.as_slice() else {
        return Ok(());
    };
    for (root, path, parent, _lock) in work {
        if parent.as_ref() == Some(head) {
            continue;
        }
        let revision = capture::revision(db, head)?;
        let (manifest, lock) = super::super::restore::restored_bytes(db, &revision)?;
        fetch(home, &root, &lock);
        definition::verify_restore(home, &root, &manifest, &lock)?;
        let mut original = Journal::from_snapshot(&root, Snapshot::read(&root)?)?;
        original.track_mirror()?;
        pack::private_dir(path.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
        original.write(&path)?;
        if let Err(failure) = pack::moves::write_mirror(&root, manifest.as_bytes(), lock.as_bytes(), head) {
            original.restore()?;
            journal::remove(&path)?;
            return Err(failure);
        }
        journal::remove(&path)?;
        changed.push(root);
    }
    Ok(())
}

use super::*;
use crate::gateway::projects::{checkout, pack, snapshot::Snapshot};
use pack::journal::{self, CHANGED, Journal};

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
        b"SELECT key FROM project_packs WHERE agentpack_id=? AND location='agentpack' ORDER BY key",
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
        let (mut parent, clean) = pack::moves::materialized(&root)?;
        if !clean {
            let previous = parent.ok_or(CHANGED)?;
            let revision = capture::capture(
                db,
                &root,
                node,
                &capture::Input {
                    agentpack_id: id.into(),
                    directory: root.to_string_lossy().into_owned(),
                    parent_revision: Some(previous),
                    ..capture::Input::default()
                },
                None,
            )?
            .revision;
            pack::moves::stamp(&root, &revision.id)?;
            parent = Some(revision.id);
        }
        work.push((key, root, path, parent, lock));
    }
    merge_heads(db, id)?;
    if work.is_empty() {
        return Ok(());
    }
    let pack = rename::agentpack(db, id)?;
    let [head] = pack.heads.as_slice() else {
        return Ok(());
    };
    for (key, root, path, parent, _lock) in work {
        if parent.as_ref() == Some(head) {
            continue;
        }
        let revision = capture::revision(db, head)?;
        let (manifest, lock) = super::super::restore::restored_bytes(db, &revision)?;
        crate::cli::definition::verify_restore(home, &root, &manifest, &lock)?;
        let mut original = Journal::from_snapshot(&root, Snapshot::read(&root)?)?;
        original.track_mirror()?;
        let mut proposed = Journal::from_snapshot(&root, Snapshot::read(&root)?)?;
        proposed.manifest = Some(manifest.into_bytes());
        proposed.lock = Some(lock.into_bytes());
        pack::private_dir(path.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
        original.write(&path)?;
        if let Err(failure) = pack::moves::publish_mirror(
            db,
            &root,
            &proposed,
            head,
            &key,
            id,
            &pack.name,
            "agentpack",
        ) {
            original.restore()?;
            journal::remove(&path)?;
            return Err(failure);
        }
        journal::remove(&path)?;
        changed.push(root);
    }
    Ok(())
}

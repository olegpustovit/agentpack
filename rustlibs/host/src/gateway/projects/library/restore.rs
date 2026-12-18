use super::*;
use crate::gateway::projects::{checkout, pack, snapshot::Snapshot};
use pack::journal::{self, CHANGED, Journal, NAMES};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    directory: String,
    #[serde(default)]
    restart: Option<bool>,
    #[serde(default)]
    preview_digest: String,
}

pub(in crate::gateway) fn restore(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let input: Input = read(request)?;
    let raw = Path::new(&input.directory);
    const UNKNOWN: Failure = (400, "choose a recent folder from this node");
    if !raw.is_absolute() || !recent_directory(g.db, raw)? {
        return Err(UNKNOWN);
    }
    let workspace = checkout::canonical(raw).map_err(|_| UNKNOWN)?;
    let node = mesh::node_id(g.db)?;
    let home = g.archive.home;
    let definition = crate::gateway::projects::packages::definition(home, &workspace, &node)?;
    let (id, selected) = (call.param("id")?, call.param("revision")?);
    let (target, manifest, lock) = transaction(g.db, false, |db| {
        let pack = rename::agentpack(db, &id)?;
        if !pack.revisions.contains(&selected) {
            return Err(MISSING);
        }
        let revision = capture::revision(db, &selected)?;
        let (manifest, lock) = restored_bytes(db, &revision)?;
        Ok((revision, manifest, lock))
    })?;
    crate::cli::definition::verify_restore(home, &definition, &manifest, &lock)?;
    {
        let _guard = checkout::lock_definition(home, &definition, true).map_err(|_| CHANGED)?;
        let path = checkout::journal_path(home, &definition);
        if let Some(interrupted) = Journal::read(&path, &definition)? {
            if interrupted.is_pack_move() {
                return Err(CHANGED);
            }
            interrupted.restore()?;
            journal::remove(&path)?;
        }
        let old = Snapshot::read(&definition)?;
        let operation = format!("restore:{id}:{selected}");
        if !input.preview_digest.is_empty()
            && old.digest(&definition, &operation) != input.preview_digest
        {
            return Err(CHANGED);
        }
        let journal = Journal::from_snapshot(&definition, old)?;
        pack::private_dir(path.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
        journal.write(&path)?;
        let apply = || -> Result<(), Failure> {
            for (file, data, mode, exists) in [
                (
                    NAMES[0],
                    manifest.as_bytes(),
                    journal.manifest_mode,
                    journal.manifest.is_some(),
                ),
                (
                    NAMES[1],
                    lock.as_bytes(),
                    journal.lock_mode,
                    journal.lock.is_some(),
                ),
            ] {
                journal::publish(
                    &definition.join(file),
                    data,
                    if exists { mode } else { 0o644 },
                )?;
            }
            Ok(())
        };
        if let Err(failure) = apply() {
            journal.restore()?;
            journal::remove(&path)?;
            return Err(failure);
        }
        journal::remove(&path)?;
        capture::capture(
            g.db,
            &definition,
            &node,
            &capture::Input {
                agentpack_id: id,
                parent_revision: Some(selected),
                directory: input.directory,
                mode: target.mode,
                label: "Restored revision".into(),
                ..Default::default()
            },
            None,
        )?;
    }
    if input.restart.unwrap_or(true) {
        crate::gateway::projects::package_edit::reload(g, Some(definition), false)?;
    }
    g.events.emit(events::Message::topic("projects"));
    super::super::json(json!({"restored": true}))
}

pub(super) fn restored_bytes(
    db: &mut Handle,
    revision: &capture::Revision,
) -> Result<(String, String), Failure> {
    const INVALID: Failure = (400, "revision needs local configuration on this machine");
    #[derive(Deserialize)]
    struct Bindings {
        values: BTreeMap<String, String>,
    }
    let body = scalar(
        db,
        b"SELECT body FROM registry_bindings WHERE revision_id=?",
        &[&text_param(&revision.id)],
    )?;
    let bindings = body
        .map(|body| serde_json::from_str::<Bindings>(&body).map_err(|_| INVALID))
        .transpose()?
        .map_or_else(BTreeMap::new, |b| b.values);
    if revision.needs_local_configuration == bindings.is_empty()
        || bindings
            .keys()
            .any(|key| !key.starts_with("manifest:/") && !key.starts_with("lock:/"))
    {
        return Err(INVALID);
    }
    let manifest = normalize::restore(&revision.manifest, "manifest:", &bindings)?;
    let lock = normalize::restore(&revision.lock, "lock:", &bindings)?;
    Ok((manifest, lock))
}

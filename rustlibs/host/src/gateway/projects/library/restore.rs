use super::*;
#[cfg(unix)]
use crate::gateway::projects::{
    checkout,
    pack::journal::{self, CHANGED, Journal},
    snapshot::Snapshot,
};

#[cfg(unix)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    directory: String,
    #[serde(default)]
    restart: Option<bool>,
    #[serde(default)]
    preview_digest: String,
}

#[cfg(unix)]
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
    let path = checkout::journal_path(home, &definition);
    if path.symlink_metadata().is_ok() {
        let _guard = checkout::lock_definition(home, &definition, true).map_err(|_| CHANGED)?;
        if let Some(interrupted) = Journal::read(&path, &definition)? {
            if interrupted.is_pack_move() {
                return Err(CHANGED);
            }
            interrupted.restore()?;
            journal::remove(&path)?;
        }
    }
    let operation = format!("restore:{id}:{selected}");
    let fresh = || -> Result<(), Failure> {
        if input.preview_digest.is_empty()
            || Snapshot::read(&definition)?.digest(&definition, &operation) == input.preview_digest
        {
            Ok(())
        } else {
            Err(CHANGED)
        }
    };
    fresh()?;
    let mode = if target.mode.is_empty() {
        "default"
    } else {
        target.mode.as_str()
    };
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    let proposed = crate::pm::frozen::DefinitionBytes {
        manifest: manifest.as_bytes(),
        lock: lock.as_bytes(),
    };
    let publication = crate::pm::frozen::prepare_publication(
        &mut pm,
        &definition,
        &workspace,
        proposed,
        &[mode.to_owned()],
        &BTreeMap::new(),
    )
    .map_err(|error| {
        g.logs.hook.fail_msg(&error);
        (400, "could not stage the selected Library revision")
    })?;
    let stale = std::cell::Cell::new(false);
    publication
        .commit_definition(|_| {
            fresh().map_err(|(_, message)| {
                stale.set(true);
                message.to_owned()
            })
        })
        .map_err(|error| {
            g.logs.hook.fail_msg(&error);
            if stale.get() {
                CHANGED
            } else {
                (400, "could not publish the selected Library revision")
            }
        })?;
    {
        let _guard = checkout::mutation_lock(home, &definition).map_err(|_| CHANGED)?;
        let installed = Snapshot::read(&definition)?;
        if installed.manifest.as_deref() != Some(manifest.as_bytes())
            || installed.lock.as_deref() != Some(lock.as_bytes())
        {
            return Err(CHANGED);
        }
        let hostname = hostname::get().map_err(|_| UNAVAILABLE)?;
        capture::capture(
            g.db,
            &definition,
            &hostname.to_string_lossy(),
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

#[cfg(not(unix))]
pub(in crate::gateway) fn restore(
    _: &mut Gateway,
    _: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    Err((503, "Library staging is unavailable on this platform"))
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

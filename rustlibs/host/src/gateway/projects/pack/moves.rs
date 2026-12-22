use super::{
    journal::{self, Fold, Journal, CHANGED, NAMES},
    *,
};
use crate::gateway::projects::{
    apps_config,
    library::capture::{self, Input},
};
use serde::Deserialize;

const BUSY: Failure = (422, "Cannot lock the project pack");
const GIT: Failure = (422, "Git could not stage the pack files");
const HEADS: Failure = (422, "Resolve the Library heads before moving the pack");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    key: String,
    directory: String,
    action: String,
    #[serde(default)]
    preview_digest: String,
}

pub(in crate::gateway) fn serve(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let input: Action = read(request)?;
    let path = Path::new(&input.directory);
    let directory = if path.is_absolute() {
        checkout::canonical(path).ok()
    } else {
        None
    }
    .ok_or((400, "choose a checkout from this node"))?;
    let browser = matches!(
        call.caller,
        Caller::Browser
            | Caller::Peer {
                forwarded: true,
                account: true
            }
    );
    if input.key.is_empty()
        || !directory.is_dir()
        || (!browser && !recent_directory(g.db, &directory)?)
    {
        return Err((400, "choose a checkout from this node"));
    }
    let node = mesh::node_id(g.db)?;
    let receipt = mutation_receipts::Receipt::for_account(g, request, call, "pack")?;
    if let Some(receipt) = &receipt {
        receipt.begin(g.db)?;
    }
    let pack = apply(
        g.db,
        g.archive.home,
        &directory,
        &node,
        &input.key,
        &input.action,
        &input.preview_digest,
    )?;
    if let Some(receipt) = &receipt {
        receipt.complete(g.db)?;
    }
    g.events.emit(events::Message::topic("projects"));
    super::super::package_edit::reload(g, pack.definition_root.clone(), false)?;
    super::super::json(serde_json::json!({"pack": pack}))
}

pub(in crate::gateway::projects) fn recover_pending(db: &mut Handle, home: &Path) -> Result<(), Failure> {
    let node = mesh::node_id(db)?;
    let entries = match std::fs::read_dir(home.join("registry/transactions")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(UNAVAILABLE),
    };
    #[derive(Deserialize)]
    struct Header { project: PathBuf, pack_fold: Option<Fold>, pack_eject: Option<journal::Eject> }
    let mut failure = None;
    for entry in entries {
        let entry = entry.map_err(|_| UNAVAILABLE)?;
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") { continue; }
        let result = (|| {
            let bytes = match checkout::metadata(&path, 64 << 20) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) => return Err(CHANGED),
            };
            let Header { project, pack_fold, pack_eject } = serde_json::from_slice(&bytes).map_err(|_| CHANGED)?;
            if pack_fold.is_none() && pack_eject.is_none() { return Ok(()); }
            if !project.is_absolute() || protected::background_read_blocked(&project) || checkout::journal_path(home, &project) != path {
                return Err(CHANGED);
            }
            if let Some(fold) = pack_fold {
                let root = checkout::folded_root(home, &fold.key);
                if fold.directory != project || checkout::key(&project, &node).as_deref() != Some(&fold.key) { return Err(CHANGED); }
                let _folded = checkout::mutation_lock(home, &root).map_err(|_| BUSY)?;
                let _checkout = checkout::lock_definition(home, &project, true).map_err(|_| BUSY)?;
                if let Some(pending) = Journal::read(&path, &project)?.filter(|pending| pending.pack_fold.is_some()) {
                    self::fold(db, home, &root, &project, &path, &pending, &node, &fold.key)?;
                }
            } else {
                let _checkout = checkout::lock_definition(home, &project, true).map_err(|_| BUSY)?;
                if let Some(pending) = Journal::read(&path, &project)?.filter(|pending| pending.pack_eject.is_some()) {
                    super::eject::recover(db, &path, &pending)?;
                }
            }
            Ok(())
        })();
        if let Err(reason) = result { failure.get_or_insert(reason); }
    }
    failure.map_or(Ok(()), Err)
}

pub(super) fn preview(
    db: &mut Handle,
    directory: &Path,
    key: &str,
    location: &str,
    head: &str,
) -> Result<String, Failure> {
    let config = json_string(apps_config::stored_config(db, key)?)?;
    let checksum = snapshot::sha256(config.as_bytes());
    Ok(Snapshot::read(directory)?.digest(directory, &format!("pack:{location}:{head}:{checksum}")))
}

pub(super) fn apply(
    db: &mut Handle,
    home: &Path,
    directory: &Path,
    node: &str,
    key: &str,
    action: &str,
    expected: &str,
) -> Result<Pack, Failure> {
    if !matches!(action, "fold" | "fold_again" | "use_repo" | "eject") {
        return Err((422, "Unknown pack action"));
    }
    let (Some(checkout), _) = checkout::definition(directory) else {
        return Err((422, "Needs a Git repository"));
    };
    super::promote::resolve(db, home, checkout, node, Some(key))?;
    let root = checkout::folded_root(home, key);
    let _folded_lock = checkout::mutation_lock(home, &root).map_err(|_| BUSY)?;
    let _checkout_lock = checkout::lock_definition(home, checkout, true).map_err(|_| BUSY)?;
    let path = checkout::journal_path(home, checkout);
    if let Some(pending) = Journal::read(&path, checkout)? {
        if pending.pack_fold.is_some() {
            fold(db, home, &root, checkout, &path, &pending, node, key)?;
            if matches!(action, "fold" | "fold_again") {
                return status(db, home, key, checkout);
            }
        } else if pending.pack_eject.is_some() {
            let committed = super::eject::recover(db, &path, &pending)?;
            if committed && action == "eject" {
                return status(db, home, key, checkout);
            }
        } else {
            return Err(CHANGED);
        }
    }
    let (_, repo) = checkout::definition(directory);
    if repo.is_some_and(|repo| repo != checkout) {
        return Err((422, "The pack must be at the checkout root"));
    }
    if action != "eject" {
        let record = status(db, home, key, checkout)?;
        preserve_mirror(db, &root, node, &record.agentpack_id)?;
    }
    let state = status(db, home, key, checkout)?;
    if state.heads.len() > 1 {
        return Err(HEADS);
    }
    if !expected.is_empty() && state.preview_digest != expected {
        return Err(CHANGED);
    }
    if action == "eject" {
        let state = if state.location == "agentpack" && state.agentpack_id.is_empty() {
            initialize_app_pack(db, &root, checkout, node, key)?;
            status(db, home, key, checkout)?
        } else {
            state
        };
        super::eject::eject(db, checkout, &path, key, &state)?;
    } else {
        let current = Snapshot::read(checkout)?;
        if current.manifest.is_none() || current.lock.is_none() {
            return Err((422, "This checkout has no pack to capture"));
        }
        clean_mirror(&root)?;
        let mut pending = Journal::from_snapshot(checkout, current)?;
        if action == "use_repo" {
            let captured = capture_checkout(db, checkout, node, key, &state.agentpack_id)?;
            publish_mirror(
                db,
                &root,
                &pending,
                &captured.revision.id,
                key,
                &captured.agentpack.id,
                &captured.agentpack.name,
                "repo",
            )?;
            bind_project(db, home, &root, checkout, node, key)?;
        } else {
            git_remove(checkout, true)?;
            pending.pack_fold = Some(Fold {
                key: key.into(),
                directory: checkout.to_owned(),
                revision: String::new(),
            });
            private_dir(path.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
            pending.write(&path)?;
            fold(db, home, &root, checkout, &path, &pending, node, key)?;
        }
    }
    status(db, home, key, checkout)
}

fn initialize_app_pack(
    db: &mut Handle,
    root: &Path,
    checkout: &Path,
    node: &str,
    key: &str,
) -> Result<(), Failure> {
    let id = keyed_id(key);
    let name = checkout
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("agentpack");
    let known = heads(db, &id)?;
    if known.len() > 1 {
        return Err(HEADS);
    }
    let revision = if let [head] = known.as_slice() {
        capture::revision(db, head)?
    } else {
        clean_mirror(root)?;
        private_dir(root.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
        let staging =
            tempfile::tempdir_in(root.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
        crate::cli::definition::write_empty_definition(staging.path(), name)
            .map_err(|_| UNAVAILABLE)?;
        let input = Input {
            directory: checkout.to_string_lossy().into_owned(),
            name: name.into(),
            agentpack_id: id.clone(),
            ..Default::default()
        };
        capture::capture(db, staging.path(), node, &input, None)?.revision
    };
    if revision.needs_local_configuration {
        return Err((
            422,
            "Move local values to an MCP connection or other local configuration before ejecting",
        ));
    }
    // If initialization was interrupted, only complete an unpublished mirror of this revision.
    if clean_mirror(root).ok().flatten().as_deref() != Some(&revision.id) {
        let snapshot = Snapshot::read(root)?;
        if [
            (&snapshot.manifest, &revision.manifest),
            (&snapshot.lock, &revision.lock),
        ]
        .iter()
        .any(|(before, next)| {
            before
                .as_deref()
                .is_some_and(|bytes| bytes != next.as_bytes())
        }) {
            return Err(CHANGED);
        }
        private_dir(root).map_err(|_| UNAVAILABLE)?;
        journal::publish(&root.join(NAMES[0]), revision.manifest.as_bytes(), 0o600)?;
        journal::publish(&root.join(NAMES[1]), revision.lock.as_bytes(), 0o600)?;
        stamp(root, &revision.id)?;
    }
    transaction(db, true, |db| {
        if heads(db, &id)?.as_slice() != [revision.id.as_str()] {
            return Err(CHANGED);
        }
        exec(db, &[b"INSERT INTO project_packs(key,location,agentpack_id,name) VALUES (?,'agentpack',?,?)", &text_param(key), &text_param(&id), &text_param(name)])
    })
}

fn capture_checkout(
    db: &mut Handle,
    checkout: &Path,
    node: &str,
    key: &str,
    id: &str,
) -> Result<capture::Captured, Failure> {
    let default_id = keyed_id(key);
    let input = Input {
        directory: checkout.to_string_lossy().into_owned(),
        agentpack_id: if id.is_empty() {
            default_id
        } else {
            id.to_owned()
        },
        ..Default::default()
    };
    capture::capture(db, checkout, node, &input, None)
}

fn fold(
    db: &mut Handle,
    home: &Path,
    root: &Path,
    checkout: &Path,
    path: &Path,
    pending: &Journal,
    node: &str,
    key: &str,
) -> Result<(), Failure> {
    let operation = pending.pack_fold.as_ref().ok_or(CHANGED)?;
    if operation.key != key
        || operation.directory != checkout
        || pending.manifest.is_none()
        || pending.lock.is_none()
    {
        return Err(CHANGED);
    }
    let state = status(db, home, key, checkout)?;
    if state.heads.len() > 1 {
        return Err(HEADS);
    }
    let mut revision = operation.revision.clone();
    let already_published = !revision.is_empty()
        && state.location == "agentpack"
        && state.heads.as_slice() == [revision.as_str()]
        && clean_mirror(root).ok().flatten().as_deref() == Some(&revision);
    let current = Snapshot::read(checkout)?;
    if (!already_published || current.manifest.is_some()) && current.manifest != pending.manifest
        || (!already_published || current.lock.is_some()) && current.lock != pending.lock
    {
        return Err(CHANGED);
    }
    if revision.is_empty() {
        git_remove(checkout, true)?;
        let captured = capture_checkout(db, checkout, node, key, &state.agentpack_id)?;
        revision = captured.revision.id;
        let mut updated = Journal::from_snapshot(checkout, current)?;
        updated.pack_fold = Some(Fold {
            key: key.into(),
            directory: checkout.to_owned(),
            revision: revision.clone(),
        });
        updated.write(path)?;
    }
    let id = if state.agentpack_id.is_empty() {
        keyed_id(key)
    } else {
        state.agentpack_id
    };
    let pack = super::super::library::pack_record(db, &id)?;
    if pack.heads.as_slice() != [revision.as_str()] {
        return Err(CHANGED);
    }
    if !already_published {
        // A crash between publishing the two files can leave a partial mirror. The journal
        // permits retry only when every file is from the old stamped snapshot or this operation.
        if clean_mirror(root).is_err() {
            let mirror = Snapshot::read(root)?;
            if mirror.manifest.is_some() && mirror.manifest != pending.manifest
                || mirror.lock.is_some() && mirror.lock != pending.lock
            {
                return Err(CHANGED);
            }
        }
        publish_mirror(
            db,
            root,
            pending,
            &revision,
            key,
            &pack.id,
            &pack.name,
            "agentpack",
        )?;
    }
    bind_project(db, home, root, checkout, node, key)?;
    git_remove(checkout, false)?;
    journal::sync_parent(&checkout.join(NAMES[0]))?;
    journal::remove(path)
}

pub(in crate::gateway::projects) fn publish_mirror(
    db: &mut Handle,
    root: &Path,
    pending: &Journal,
    revision: &str,
    key: &str,
    id: &str,
    name: &str,
    location: &str,
) -> Result<(), Failure> {
    private_dir(root).map_err(|_| UNAVAILABLE)?;
    let manifest = pending.manifest.as_deref().ok_or(CHANGED)?;
    let lock = pending.lock.as_deref().ok_or(CHANGED)?;
    let config = json_string(apps_config::parse_config(manifest)?)?;
    let known = capture::revision(db, revision)?;
    if known.agentpack_id != id {
        return Err(CHANGED);
    }
    if !known.needs_local_configuration
        && (!capture::same_document(
            &known.manifest,
            std::str::from_utf8(manifest).map_err(|_| CHANGED)?,
        ) || !capture::same_document(
            &known.lock,
            std::str::from_utf8(lock).map_err(|_| CHANGED)?,
        ))
    {
        return Err(CHANGED);
    }
    transaction(db, true, |db| {
        let current = heads(db, id)?;
        if current.as_slice() != [revision] {
            return Err(CHANGED);
        }
        write_mirror(root, manifest, lock, revision)?;
        exec(db, &[b"INSERT INTO project_packs(key,location,agentpack_id,name) VALUES (?,?,?,?) ON CONFLICT(key) DO UPDATE SET location=excluded.location,agentpack_id=excluded.agentpack_id,name=excluded.name", &text_param(key), &text_param(location), &text_param(id), &text_param(name)])?;
        exec(db, &[b"INSERT INTO project_app_configs(project_key,spec) VALUES (?,?) ON CONFLICT(project_key) DO UPDATE SET spec=excluded.spec WHERE spec<>excluded.spec", &text_param(key), &text_param(&config)])
    })
}

pub(in crate::gateway::projects) fn write_mirror(root: &Path, manifest: &[u8], lock: &[u8], revision: &str) -> Result<(), Failure> {
    journal::publish(&root.join(NAMES[0]), manifest, 0o600)?;
    journal::publish(&root.join(NAMES[1]), lock, 0o600)?;
    stamp(root, revision)
}

pub(in crate::gateway::projects) fn preserve_mirror(db: &mut Handle, root: &Path, node: &str, id: &str) -> Result<Option<String>, Failure> {
    let (parent, clean) = materialized(root)?;
    if clean { return Ok(parent); }
    if id.is_empty() { return Err(CHANGED); }
    let revision = capture::capture(db, root, node, &Input {
        agentpack_id: id.into(),
        directory: root.to_string_lossy().into_owned(),
        parent_revision: Some(parent.ok_or(CHANGED)?),
        ..Default::default()
    }, None)?.revision.id;
    stamp(root, &revision)?;
    Ok(Some(revision))
}

pub(in crate::gateway::projects) fn clean_mirror(root: &Path) -> Result<Option<String>, Failure> {
    let (parent, clean) = materialized(root)?;
    if !clean {
        return Err(CHANGED);
    }
    Ok(parent)
}

pub(in crate::gateway::projects) fn materialized(root: &Path) -> Result<(Option<String>, bool), Failure> {
    let data = packages::read_optional(&root.join(".project-pack"))?;
    let snapshot = Snapshot::read(root)?;
    let Some(data) = data else {
        return Ok((None, snapshot.manifest.is_none() && snapshot.lock.is_none()));
    };
    let value = std::str::from_utf8(&data).map_err(|_| CHANGED)?;
    let (revision, digest) = value.trim().split_once(' ').ok_or(CHANGED)?;
    if revision.is_empty() || digest.is_empty() {
        return Err(CHANGED);
    }
    Ok((Some(revision.into()), snapshot.digest(root, revision) == digest))
}

pub(in crate::gateway::projects) fn stamp(root: &Path, revision: &str) -> Result<(), Failure> {
    let digest = Snapshot::read(root)?.digest(root, revision);
    journal::publish(
        &root.join(".project-pack"),
        format!("{revision} {digest}\n").as_bytes(),
        0o600,
    )
}

fn git_remove(directory: &Path, dry: bool) -> Result<(), Failure> {
    let flag = if dry { "-n" } else { "--ignore-unmatch" };
    checkout::git(directory, &["rm", flag, "--", NAMES[0], NAMES[1]]).ok_or(GIT)?;
    Ok(())
}

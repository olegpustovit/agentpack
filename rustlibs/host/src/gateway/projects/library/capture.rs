use super::{normalize, rename, *};
use crate::gateway::projects::{checkout, snapshot::Snapshot};
use std::{fs, io, path::PathBuf};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(in crate::gateway::projects) struct Input {
    pub directory: String,
    pub name: String,
    pub agentpack_id: String,
    pub label: String,
    pub mode: String,
    pub auto_capture: bool,
    #[serde(skip)]
    pub parent_revision: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub(in crate::gateway::projects) struct Revision {
    pub id: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) schema: u8,
    pub agentpack_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) parent_ids: Vec<String>,
    pub manifest: String,
    pub lock: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) package_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) source_node: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) project: String,
    #[serde(serialize_with = "time")]
    pub(super) created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_local_configuration: bool,
}

fn is_zero(number: &u8) -> bool {
    *number == 0
}

#[derive(Serialize)]
pub(in crate::gateway::projects) struct Captured {
    pub agentpack: rename::Agentpack,
    pub revision: Revision,
}

pub(in crate::gateway) fn save_agentpack(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    let input: Input = read(request)?;
    let directory = Path::new(&input.directory);
    const UNKNOWN: Failure = (400, "choose a recent folder from this node");
    if !directory.is_absolute() || !recent_directory(g.db, directory)? {
        return Err(UNKNOWN);
    }
    let directory = checkout::canonical(directory).map_err(|_| UNKNOWN)?;
    let node = mesh::node_id(g.db)?;
    let home = g.archive.home;
    let definition = crate::gateway::projects::packages::definition(home, &directory, &node)?;
    let _guard = checkout::mutation_lock(home, &definition)
        .map_err(|_| (400, "project definition is busy"))?;
    let hostname = hostname::get().map_err(|_| UNAVAILABLE)?;
    let captured = capture(g.db, &definition, &hostname.to_string_lossy(), &input, None)?;
    set_capture(
        home,
        &definition,
        &captured.agentpack.id,
        input.auto_capture,
    )?;
    super::super::json(captured)
}

pub(in crate::gateway::projects) fn capture(
    db: &mut Handle,
    definition: &Path,
    node: &str,
    input: &Input,
    folded_key: Option<&str>,
) -> Result<Captured, Failure> {
    let snapshot = Snapshot::read(definition)?;
    let (manifest_bytes, lock_bytes) = (
        snapshot
            .manifest
            .ok_or((400, "project manifest is missing"))?,
        snapshot.lock.ok_or((400, "project lockfile is missing"))?,
    );
    let mut bindings = BTreeMap::new();
    let manifest = normalize::document(&manifest_bytes, "manifest:", &mut bindings)?;
    let lock = normalize::document(&lock_bytes, "lock:", &mut bindings)?;
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    crate::gateway::projects::packages::manifest(&mut pm, definition, manifest.as_bytes())
        .map_err(|_| (400, "invalid snapshot manifest"))?;
    let pins = packages::decode_lock(&mut pm, lock.as_bytes())?;
    let id = if input.agentpack_id.is_empty() {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| UNAVAILABLE)?;
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    } else if valid_id(&input.agentpack_id) {
        input.agentpack_id.clone()
    } else {
        return Err((400, "invalid agentpack id"));
    };
    let param = text_param(&id);
    let project = normalize::metadata(&input.directory);
    let node = normalize::metadata(node);
    transaction(db, true, |db| {
        if delete::find_tombstone(db, &param)?.is_some() {
            return Err((400, "agentpack was deleted and cannot be captured"));
        }
        let (mut pack, new) = match rename::agentpack(db, &id) {
            Ok(pack) => (pack, false),
            Err(MISSING) if revisions(db, &param)?.is_empty() => {
                let requested = input.name.trim();
                let name = if requested.is_empty() {
                    Path::new(&input.directory)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("agentpack")
                } else {
                    requested
                };
                if !rename::clean(name) {
                    return Err((400, "agentpack name contains credential-shaped data"));
                }
                (
                    rename::Agentpack {
                        id: id.clone(),
                        name: name.into(),
                        revisions: Vec::new(),
                        heads: Vec::new(),
                    },
                    true,
                )
            }
            Err(error) => return Err(error),
        };
        let parent_ids = if let Some(parent) = &input.parent_revision {
            if !pack.revisions.contains(parent) {
                return Err(MISSING);
            }
            vec![parent.clone()]
        } else {
            if pack.heads.len() > 1 {
                merge::merge_all_heads(db, &id)?;
                pack = rename::agentpack(db, &id)?;
            }
            match pack.heads.as_slice() {
                [] => pack.revisions.last().cloned().into_iter().collect(),
                [head] => vec![head.clone()],
                heads => {
                    let mut parent: Option<(bool, DateTime<Utc>, String)> = None;
                    for head in heads {
                        let revision = revision(db, head)?;
                        let own = revision.source_node == node && revision.project == project;
                        if parent.as_ref().is_none_or(|(current_own, created_at, _)| {
                            (own, revision.created_at) > (*current_own, *created_at)
                        }) {
                            parent = Some((own, revision.created_at, revision.id));
                        }
                    }
                    parent.map(|(_, _, id)| id).into_iter().collect()
                }
            }
        };
        for head in &pack.heads {
            let known = revision(db, head)?;
            if known.mode == input.mode
                && same_document(&known.manifest, &manifest)
                && same_document(&known.lock, &lock)
            {
                put_bindings(db, head, &bindings)?;
                publish_fold(db, folded_key, definition, &pack, head)?;
                return Ok(Captured {
                    agentpack: pack,
                    revision: known,
                });
            }
        }
        let mut package_ids = Vec::with_capacity(pins.len());
        for pin in pins {
            package_ids.push(packages::store_pin(db, pin, &node, &project)?);
        }
        package_ids.sort_unstable();
        let created_at = std::time::SystemTime::now().into();
        let mut revision = Revision {
            id: String::new(),
            schema: 1,
            agentpack_id: id.clone(),
            parent_ids: parent_ids.clone(),
            manifest,
            lock,
            package_ids,
            source_node: node.clone(),
            project,
            created_at,
            label: normalize::metadata(&input.label),
            mode: input.mode.clone(),
            needs_local_configuration: !bindings.is_empty(),
        };
        revision.id = store_object(db, json_string(&revision)?)?;
        put_bindings(db, &revision.id, &bindings)?;
        if new {
            rename::write_name(db, &pack, &node, created_at)?;
        }
        pack.revisions.push(revision.id.clone());
        pack.heads.retain(|head| !parent_ids.contains(head));
        pack.heads.push(revision.id.clone());
        pack.heads.sort_unstable();
        rename::write_metadata(db, &pack)?;
        publish_fold(db, folded_key, definition, &pack, &revision.id)?;
        Ok(Captured {
            agentpack: pack,
            revision,
        })
    })
}

pub(in crate::gateway::projects) fn revision(
    db: &mut Handle,
    id: &str,
) -> Result<Revision, Failure> {
    let body = scalar(
        db,
        b"SELECT body FROM registry_objects WHERE digest=?",
        &[&text_param(id)],
    )?
    .ok_or(MISSING)?;
    if delete::revision_kind(id, &body)? {
        return Err(MISSING);
    }
    let mut revision: Revision =
        serde_json::from_str(&body).map_err(|_| (400, "invalid registry revision JSON"))?;
    revision.id = id.to_owned();
    Ok(revision)
}

pub(in crate::gateway::projects) fn same_document(a: &str, b: &str) -> bool {
    let left = toml_edit::de::from_str::<Value>(a);
    let right = toml_edit::de::from_str::<Value>(b);
    matches!((left, right), (Ok(a), Ok(b)) if a == b)
}

pub(super) fn store_object(db: &mut Handle, body: String) -> Result<String, Failure> {
    let id = digest(&body);
    let param = text_param(&id);
    exec(
        db,
        &[
            b"INSERT OR IGNORE INTO registry_objects(digest,body) VALUES (?,?)",
            &param,
            &text_param(&body),
        ],
    )?;
    if scalar(
        db,
        b"SELECT body FROM registry_objects WHERE digest=?",
        &[&param],
    )?
    .as_deref()
        != Some(&body)
    {
        return Err((400, "registry object collision"));
    }
    Ok(id)
}

pub(super) fn put_bindings(
    db: &mut Handle,
    id: &str,
    bindings: &BTreeMap<String, String>,
) -> Result<(), Failure> {
    if bindings.is_empty() {
        return Ok(());
    }
    let body = json_string(json!({"values": bindings}))?;
    exec(db, &[b"INSERT INTO registry_bindings(revision_id,body) VALUES (?,?) ON CONFLICT(revision_id) DO UPDATE SET body=excluded.body WHERE body<>excluded.body", &text_param(id), &text_param(&body)])
}

fn capture_path(home: &Path, definition: &Path) -> PathBuf {
    let hash = crate::gateway::projects::snapshot::sha256(definition.to_string_lossy().as_bytes());
    home.join("registry/captures")
        .join(format!("{}.json", &hash[..16]))
}

pub(in crate::gateway::projects) fn capture_enabled(
    db: &mut Handle,
    home: &Path,
    definition: &Path,
    workspace: &Path,
) -> Result<(), Failure> {
    #[derive(Deserialize)]
    struct Setting {
        agentpack_id: String,
        enabled: bool,
    }
    let bytes = match checkout::metadata(&capture_path(home, definition), 8192) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(UNAVAILABLE),
    };
    let setting: Setting = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
    if !setting.enabled || !valid_id(&setting.agentpack_id) {
        return Err(UNAVAILABLE);
    }
    let hostname = hostname::get().map_err(|_| UNAVAILABLE)?;
    capture(
        db,
        definition,
        &hostname.to_string_lossy(),
        &Input {
            directory: workspace.to_string_lossy().into_owned(),
            agentpack_id: setting.agentpack_id,
            ..Default::default()
        },
        None,
    )?;
    Ok(())
}

fn set_capture(home: &Path, definition: &Path, id: &str, enabled: bool) -> Result<(), Failure> {
    let path = capture_path(home, definition);
    if !enabled {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(UNAVAILABLE),
        };
    }
    pack::private_dir(path.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
    let bytes = json_string(json!({"agentpack_id": id, "enabled": true}))?;
    lifecycle::publish_private(&path, bytes.as_bytes()).map_err(|_| UNAVAILABLE)
}

fn publish_fold(
    db: &mut Handle,
    key: Option<&str>,
    root: &Path,
    pack: &rename::Agentpack,
    revision: &str,
) -> Result<(), Failure> {
    let Some(key) = key else {
        return Ok(());
    };
    let stamp = Snapshot::read(root)?.digest(root, revision);
    lifecycle::publish_private(
        &root.join(".project-pack"),
        format!("{revision} {stamp}\n").as_bytes(),
    )
    .map_err(|_| UNAVAILABLE)?;
    exec(
        db,
        &[
            b"INSERT INTO project_packs(key,location,agentpack_id,name) VALUES (?,'agentpack',?,?)",
            &text_param(key),
            &text_param(&pack.id),
            &text_param(&pack.name),
        ],
    )
}

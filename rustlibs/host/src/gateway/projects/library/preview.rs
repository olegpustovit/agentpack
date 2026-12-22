use super::*;
use crate::gateway::projects::snapshot::Snapshot;

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Diff {
    pub add: Vec<String>,
    pub update: Vec<String>,
    pub remove: Vec<String>,
    mode: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    checkout_matches: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) preview_digest: String,
}

pub(in crate::gateway) fn restore_preview(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let raw = Path::new(call.arg("directory").unwrap_or_default());
    const UNKNOWN: Failure = (400, "choose a recent folder from this node");
    if !raw.is_absolute() || !recent_directory(g.db, raw)? {
        return Err(UNKNOWN);
    }
    let directory = crate::gateway::projects::checkout::canonical(raw).map_err(|_| UNKNOWN)?;
    let node = mesh::node_id(g.db)?;
    let definition =
        crate::gateway::projects::packages::definition(g.archive.home, &directory, &node)?;
    let (id, revision) = (call.param("id")?, call.param("revision")?);
    super::super::json(preview(g.db, &id, &revision, &definition)?)
}

pub(super) fn preview(
    db: &mut Handle,
    id: &str,
    revision: &str,
    definition: &Path,
) -> Result<Diff, Failure> {
    if !valid_id(id) || !valid_digest(revision) {
        return Err(MISSING);
    }
    let sql = b"SELECT body FROM registry_objects r WHERE digest=?1 AND json_extract(body,'$.agentpack_id')=?2
    AND json_type(body,'$.saved_package') IS NULL AND NOT EXISTS(SELECT 1 FROM registry_tombstones t WHERE json_extract(t.body,'$.agentpack_id')=?2)";
    let body = scalar(db, sql, &[&text_param(revision), &text_param(id)])?.ok_or(MISSING)?;
    verify(revision, &body)?;
    let view: Value = serde_json::from_str(&body).map_err(|_| UNAVAILABLE)?;
    let lock = view["lock"].as_str().ok_or(MISSING)?;
    let current = Snapshot::read(definition)?;
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    let new = pins(&mut pm, lock.as_bytes())?;
    let old = match (current.manifest.is_some(), current.lock.as_deref()) {
        (true, Some(lock)) => pins(&mut pm, lock)?,
        _ => BTreeMap::new(),
    };
    let mut diff = diff(&old, &new);
    diff.checkout_matches = current.lock.is_some()
        && diff.add.is_empty() && diff.update.is_empty() && diff.remove.is_empty()
        && current.manifest.as_deref()
            .and_then(|bytes| normalize::document(bytes, "manifest:", &mut BTreeMap::new()).ok())
            .zip(view["manifest"].as_str())
            .is_some_and(|(actual, saved)| capture::same_document(&actual, saved));
    diff.mode = view["mode"].as_str().unwrap_or_default().into();
    diff.preview_digest = current.digest(definition, &format!("restore:{id}:{revision}"));
    Ok(diff)
}

pub(in crate::gateway::projects) fn compare_checkout(
    directory: &Path,
    revision: &capture::Revision,
) -> Result<(bool, [usize; 3]), Failure> {
    let current = Snapshot::read(directory)?;
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    let target = pins(&mut pm, revision.lock.as_bytes())?;
    let actual = current
        .lock
        .as_deref()
        .map(|bytes| pins(&mut pm, bytes))
        .transpose()?
        .unwrap_or_default();
    let differences = diff(&target, &actual);
    let same = current
        .manifest
        .as_deref()
        .map(|bytes| normalize::document(bytes, "manifest:", &mut BTreeMap::new()))
        .transpose()?
        .is_some_and(|text| capture::same_document(&text, &revision.manifest))
        && current.lock.is_some()
        && differences.add.is_empty()
        && differences.update.is_empty()
        && differences.remove.is_empty();
    Ok((
        same,
        [
            differences.add.len(),
            differences.update.len(),
            differences.remove.len(),
        ],
    ))
}

fn diff(old: &BTreeMap<String, Value>, new: &BTreeMap<String, Value>) -> Diff {
    let mut diff = Diff::default();
    for (name, pin) in new {
        match old.get(name) {
            None => diff.add.push(name.clone()),
            Some(before) if before != pin => diff.update.push(name.clone()),
            _ => {}
        }
    }
    diff.remove = old
        .keys()
        .filter(|name| !new.contains_key(*name))
        .cloned()
        .collect();
    diff
}

fn pins(pm: &mut Handle, bytes: &[u8]) -> Result<BTreeMap<String, Value>, Failure> {
    let mut pins = BTreeMap::new();
    for pin in packages::decode_lock(pm, bytes)? {
        let module = pin["module"]
            .as_str()
            .ok_or((400, "invalid agentpack revision lock"))?;
        pins.insert(module.into(), pin);
    }
    Ok(pins)
}

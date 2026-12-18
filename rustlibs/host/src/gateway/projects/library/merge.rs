use super::*;
use capture::Revision;
use std::collections::BTreeSet;

const INVALID: Failure = (400, "invalid agentpack revision snapshot");
const STALE: Failure = (
    400,
    "these versions were already merged; review the conflict again",
);
const SNAPSHOT: &str = "snapshot:";
const KEYED: [(&str, &str); 2] = [("packages", "module"), ("mcp_servers", "name")];

#[derive(Serialize)]
struct Conflict {
    heads: Vec<String>,
    fields: Vec<Field>,
}

#[derive(Serialize)]
struct Field {
    path: String,
    name: String,
    base: String,
    values: BTreeMap<String, String>,
}

#[derive(Default)]
struct Document {
    manifest: Value,
    lock: Value,
    mode: String,
}

impl Document {
    fn load(revision: &Revision) -> Result<Self, Failure> {
        let manifest = toml_edit::de::from_str(&revision.manifest).map_err(|_| INVALID)?;
        let mut lock: Value = toml_edit::de::from_str(&revision.lock).map_err(|_| INVALID)?;
        for (table, key) in KEYED {
            if let Some(items) = lock.get_mut(table).and_then(|value| value.as_array_mut()) {
                let mut entries = serde_json::Map::new();
                for item in std::mem::take(items) {
                    let name = item[key]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .ok_or(INVALID)?;
                    entries.insert(name.into(), item);
                }
                lock[table] = Value::Object(entries);
            }
        }
        Ok(Self {
            manifest,
            lock,
            mode: revision.mode.clone(),
        })
    }
}

pub(in crate::gateway) fn conflict(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    let conflict = transaction(g.db, false, |db| {
        let pack = rename::agentpack(db, &id)?;
        for (index, left) in pack.heads.iter().enumerate() {
            for right in &pack.heads[index + 1..] {
                let left = capture::revision(db, left)?;
                let right = capture::revision(db, right)?;
                let (_, fields) = merge(db, &left, &right, &BTreeMap::new())?;
                if !fields.is_empty() {
                    return Ok(Conflict {
                        heads: vec![left.id, right.id],
                        fields,
                    });
                }
            }
        }
        Ok(Conflict {
            heads: Vec::new(),
            fields: Vec::new(),
        })
    })?;
    super::super::json(conflict)
}

pub(in crate::gateway) fn resolve(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        heads: Vec<String>,
        choices: BTreeMap<String, String>,
    }
    let mut input: Input = read(request)?;
    input.heads.sort_unstable();
    let [a, b] = input.heads.as_slice() else {
        return Err(STALE);
    };
    if a == b {
        return Err(STALE);
    }
    let id = call.param("id")?;
    let revision = transaction(g.db, true, |db| {
        let pack = rename::agentpack(db, &id)?;
        if !pack.heads.contains(a) || !pack.heads.contains(b) {
            return Err(STALE);
        }
        let left = capture::revision(db, a)?;
        let right = capture::revision(db, b)?;
        let (mut revision, fields) = merge(db, &left, &right, &input.choices)?;
        if let Some(field) = fields.first() {
            let known = match field.name.as_str() {
                "Mode" => "choose a version for Mode",
                "Whole project" => "choose a version for Whole project",
                _ => "choose a version for every conflicting field",
            };
            return Err((400, known));
        }
        let node = hostname::get()
            .ok()
            .and_then(|name| name.into_string().ok())
            .unwrap_or_default();
        revision.source_node = normalize::metadata(&node);
        revision.created_at = std::time::SystemTime::now().into();
        revision.label = "Resolved conflict".into();
        commit(db, &mut revision)?;
        revision.id.clear();
        Ok(revision)
    })?;
    super::super::json(revision)
}

fn commit(db: &mut Handle, revision: &mut Revision) -> Result<(), Failure> {
    revision.id = capture::store_object(db, json_string(&revision)?)?;
    bindings(db, revision)?;
    let pack = rename::agentpack(db, &revision.agentpack_id)?;
    rename::write_metadata(db, &pack)
}

pub(in crate::gateway) fn reconcile(db: &mut Handle) -> Result<(), Failure> {
    let mut failure = None;
    for id in details::ids(db)? {
        let result = transaction(db, true, |db| {
            // A linked project has to materialize its local edits before its heads can be merged.
            if integer_query(
                db,
                b"SELECT EXISTS(SELECT 1 FROM project_packs WHERE agentpack_id=?)",
                &[&text_param(&id)],
            )
            .map_err(|_| UNAVAILABLE)?
                == Some(1)
            {
                return Ok(());
            }
            while let Some(mut revision) = equivalent_heads(db, &id)? {
                commit(db, &mut revision)?;
            }
            Ok(())
        });
        if let Err(reason) = result {
            failure.get_or_insert(reason);
        }
    }
    failure.map_or(Ok(()), Err)
}

fn equivalent_heads(db: &mut Handle, id: &str) -> Result<Option<Revision>, Failure> {
    let pack = match rename::agentpack(db, id) {
        Ok(pack) => pack,
        Err(MISSING) => return Ok(None),
        Err(failure) => return Err(failure),
    };
    if pack.heads.len() < 2 {
        return Ok(None);
    }
    let heads = pack
        .heads
        .iter()
        .map(|id| capture::revision(db, id))
        .collect::<Result<Vec<_>, _>>()?;
    let left = &heads[0];
    // shortcut: require equivalent heads until both hosts serialize merged TOML identically.
    if heads[1..].iter().any(|right| !same_snapshot(left, right)) {
        return Ok(None);
    }
    let (revision, fields) = merge(db, left, &heads[1], &BTreeMap::new())?;
    Ok(fields.is_empty().then_some(revision))
}

fn same_snapshot(left: &Revision, right: &Revision) -> bool {
    left.mode == right.mode
        && capture::same_document(&left.manifest, &right.manifest)
        && capture::same_document(&left.lock, &right.lock)
}

fn history(db: &mut Handle, id: &str) -> Result<BTreeMap<String, Revision>, Failure> {
    let mut result = BTreeMap::new();
    let mut pending = vec![id.to_owned()];
    let mut seen = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        match capture::revision(db, &id) {
            Ok(revision) => {
                pending.extend(revision.parent_ids.iter().cloned());
                result.insert(id, revision);
            }
            Err(MISSING) => (),
            Err(failure) => return Err(failure),
        }
    }
    Ok(result)
}

fn merge(
    db: &mut Handle,
    left: &Revision,
    right: &Revision,
    choices: &BTreeMap<String, String>,
) -> Result<(Revision, Vec<Field>), Failure> {
    let mut result = Revision {
        id: String::new(),
        schema: 1,
        agentpack_id: left.agentpack_id.clone(),
        parent_ids: vec![left.id.clone(), right.id.clone()],
        manifest: String::new(),
        lock: String::new(),
        package_ids: Vec::new(),
        source_node: left.source_node.clone(),
        project: left.project.clone(),
        created_at: left.created_at.max(right.created_at),
        label: "Merged automatically".into(),
        mode: String::new(),
        needs_local_configuration: false,
    };
    let picked = choices.get(SNAPSHOT).and_then(|winner| {
        if winner == &left.id {
            Some(left)
        } else if winner == &right.id {
            Some(right)
        } else {
            None
        }
    });
    if let Some(picked) = picked.or_else(|| same_snapshot(left, right).then_some(left)) {
        result.manifest = picked.manifest.clone();
        result.lock = picked.lock.clone();
        result.mode = picked.mode.clone();
        result.needs_local_configuration = picked.needs_local_configuration;
    } else {
        let left_history = history(db, &left.id)?;
        let right_history = history(db, &right.id)?;
        let ancestor = left_history
            .iter()
            .filter(|(id, _)| right_history.contains_key(*id))
            .map(|(_, rev)| rev)
            .max_by(|a, b| {
                a.created_at
                    .cmp(&b.created_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
        let base = ancestor
            .map(Document::load)
            .transpose()?
            .unwrap_or_default();
        let ours = Document::load(left)?;
        let theirs = Document::load(right)?;
        let mut merge = Merger {
            left: &left.id,
            right: &right.id,
            choices,
            fields: Vec::new(),
        };
        let manifest = merge.value(
            "manifest",
            &[],
            &base.manifest,
            &ours.manifest,
            &theirs.manifest,
        )?;
        let mut lock = merge.value("lock", &[], &base.lock, &ours.lock, &theirs.lock)?;
        let mode = merge.value(
            "mode",
            &["mode"],
            &Value::from(base.mode),
            &Value::from(ours.mode),
            &Value::from(theirs.mode),
        )?;
        if !merge.fields.is_empty() {
            merge.fields.sort_by(|a, b| a.path.cmp(&b.path));
            return Ok((result, merge.fields));
        }
        for (table, _) in KEYED {
            if let Some(map) = lock.get_mut(table).and_then(Value::as_object_mut) {
                let entries = std::mem::take(map).into_values().collect();
                lock[table] = Value::Array(entries);
            }
        }
        let manifest = toml_edit::ser::to_string(&manifest).map_err(|_| INVALID)?;
        let mut document = toml_edit::ser::to_document(&lock).map_err(|_| INVALID)?;
        for (table, _) in KEYED {
            if let Some(item) = document.remove(table) {
                if !item.as_array().is_some_and(|items| items.is_empty()) {
                    let array = item.into_array_of_tables().map_err(|_| INVALID)?;
                    document.insert(table, toml_edit::Item::ArrayOfTables(array));
                }
            }
        }
        result.lock = document.to_string();
        result.manifest = manifest;
        result.mode = mode.as_str().unwrap_or_default().into();
        let mut local = BTreeMap::new();
        result.manifest = normalize::document(result.manifest.as_bytes(), "manifest:", &mut local)?;
        result.needs_local_configuration = !local.is_empty();
    }
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    let pins = packages::decode_lock(&mut pm, result.lock.as_bytes());
    if crate::cli::definition::decode_manifest(&mut pm, &result.manifest, "agentpack").is_err()
        || pins.is_err()
    {
        return Ok((
            result,
            vec![Field {
                path: SNAPSHOT.into(),
                name: "Whole project".into(),
                base: String::new(),
                values: BTreeMap::from([
                    (left.id.clone(), left.project.clone()),
                    (right.id.clone(), right.project.clone()),
                ]),
            }],
        ));
    }
    let mut wanted: BTreeSet<_> = pins?
        .into_iter()
        .map(|pin| {
            (
                pin["module"].as_str().unwrap_or_default().to_owned(),
                pin["commit"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let candidates: BTreeSet<_> = left.package_ids.iter().chain(&right.package_ids).collect();
    for id in candidates {
        let body = scalar(
            db,
            b"SELECT body FROM registry_objects WHERE digest=?",
            &[&text_param(id)],
        )?
        .ok_or(MISSING)?;
        let package = packages::PackageRecord::decode(id.clone(), &body)?;
        if wanted.remove(&(package.module, package.commit)) {
            result.package_ids.push(id.clone());
        }
    }
    Ok((result, Vec::new()))
}

struct Merger<'a> {
    left: &'a str,
    right: &'a str,
    choices: &'a BTreeMap<String, String>,
    fields: Vec<Field>,
}

impl Merger<'_> {
    fn value(
        &mut self,
        doc: &str,
        path: &[&str],
        base: &Value,
        left: &Value,
        right: &Value,
    ) -> Result<Value, Failure> {
        if left == right || base == right {
            return Ok(left.clone());
        }
        if base == left {
            return Ok(right.clone());
        }
        if (path.len() <= 1 || path == ["mcp", "servers"])
            && [base, left, right]
                .iter()
                .all(|side| side.is_object() || side.is_null())
        {
            let mut keys = BTreeSet::new();
            for side in [base, left, right] {
                if let Some(obj) = side.as_object() {
                    keys.extend(obj.keys());
                }
            }
            let mut out = serde_json::Map::new();
            for key in keys {
                let mut next = path.to_vec();
                next.push(key);
                let value = self.value(doc, &next, &base[key], &left[key], &right[key])?;
                if !value.is_null() {
                    out.insert(key.clone(), value);
                }
            }
            if out.is_empty() && (left.is_null() || right.is_null()) {
                return Ok(Value::Null);
            }
            return Ok(Value::Object(out));
        }
        let id = format!(
            "{doc}:{}",
            path.iter()
                .map(|part| part.replace('~', "~0").replace('/', "~1"))
                .collect::<Vec<_>>()
                .join("/")
        );
        let winner = self.choices.get(&id).map(String::as_str);
        if winner == Some(self.left) {
            return Ok(left.clone());
        }
        if winner == Some(self.right) {
            return Ok(right.clone());
        }
        self.fields.push(Field {
            path: id,
            name: if doc == "mode" {
                "Mode".into()
            } else {
                path.last().copied().unwrap_or(doc).into()
            },
            base: display(base)?,
            values: BTreeMap::from([
                (self.left.into(), display(left)?),
                (self.right.into(), display(right)?),
            ]),
        });
        Ok(Value::Null)
    }
}

fn display(value: &Value) -> Result<String, Failure> {
    if value.is_null() {
        return Ok("Removed".into());
    }
    if let Some(text) = value.as_str() {
        return Ok(text.into());
    }
    if let Some(commit) = value["commit"].as_str() {
        return Ok(commit.chars().take(7).collect());
    }
    json_string(value)
}

fn bindings(db: &mut Handle, revision: &Revision) -> Result<(), Failure> {
    let mut local = BTreeMap::new();
    if !revision.needs_local_configuration {
        return Ok(());
    }
    normalize::document(revision.manifest.as_bytes(), "manifest:", &mut local)?;
    normalize::document(revision.lock.as_bytes(), "lock:", &mut local)?;
    let mut collected = BTreeMap::<String, String>::new();
    for parent in &revision.parent_ids {
        if let Some(body) = scalar(
            db,
            b"SELECT body FROM registry_bindings WHERE revision_id=?",
            &[&text_param(parent)],
        )? {
            let data: Value = serde_json::from_str(&body).map_err(|_| INVALID)?;
            for (key, value) in data["values"].as_object().into_iter().flatten() {
                if let Some(value) = value.as_str().filter(|_| local.contains_key(key)) {
                    collected.insert(key.clone(), value.to_owned());
                }
            }
        }
    }
    capture::put_bindings(db, &revision.id, &collected)
}

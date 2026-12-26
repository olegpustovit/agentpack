use super::*;

pub(crate) mod cache;
use crate::gateway::projects::{
    artifacts::{
        self, inventory,
        tree::{self, MAX_BYTES, MAX_FILES, TreeFile},
    },
    checkout, snapshot,
};
use std::{
    collections::BTreeSet,
    sync::LazyLock,
    time::{Duration, Instant},
};

const INVALID: Failure = (400, "Review the package name, selection, and operation ID.");
const CHANGED: Failure = (
    409,
    "List the folder again and review the current selection.",
);
const LARGE: Failure = (
    413,
    "The selected files exceed the Library package size limit.",
);
const REMOVED: Failure = (409, "The Library package was removed.");
const CONFLICT: Failure = (409, "A selected item has a packaging conflict.");
const TAKEN: Failure = (409, "That Library package name is already in use.");
const PEER: Failure = (
    503,
    "Bring enrolled gateways online and update them before saving a package.",
);

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
pub(in crate::gateway::projects) struct RequestBody {
    pub directory: String,
    pub items: Vec<Selection>,
    pub operation_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub package_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expected_revision: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::projects) struct Selection {
    pub id: String,
    pub content_hash: String,
}

#[derive(Deserialize, Serialize, PartialEq)]
pub(in crate::gateway::projects) struct Item {
    pub id: String,
    pub paths: Vec<String>,
    pub content_hash: String,
}

#[derive(Deserialize, Serialize)]
pub(in crate::gateway::projects) struct Source {
    pub checkout: String,
    pub items: Vec<Item>,
}

#[derive(Deserialize, Serialize)]
pub(in crate::gateway::projects) struct Revision {
    pub saved_package: Source,
    id: String,
    schema: u8,
    agentpack_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parent_ids: Vec<String>,
    manifest: String,
    lock: String,
    package_ids: Vec<String>,
    pub source_node: String,
    pub project: String,
    #[serde(serialize_with = "time")]
    created_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize)]
struct Operation {
    object_type: String,
    schema: u8,
    key: String,
    request: String,
    revision: String,
    changed: bool,
}

#[derive(Deserialize, Serialize)]
struct Tree {
    object_type: String,
    schema: u8,
    content_hash: String,
    files: Vec<TreeFile>,
}

#[derive(Serialize)]
pub(in crate::gateway::projects) struct Offer {
    pub id: String,
    pub module: String,
    pub name: String,
    pub revision: String,
    pub commit: String,
    pub cache_key: String,
    content_hash: String,
    pub spec: String,
    changed: bool,
}

pub(in crate::gateway::projects) struct Use {
    pub id: String,
    pub name: String,
    pub revision: String,
    pub content_hash: String,
}

pub(in crate::gateway) fn save(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    if !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    let input: RequestBody = read(request)?;
    let result = match write(g, call, input, None) {
        Ok(result) => return super::super::json(result),
        Err(err) => err,
    };
    let code = match result {
        INVALID => "invalid_input",
        CHANGED => "source_changed",
        LARGE => "package_too_large",
        REMOVED => "library_removed",
        CONFLICT => "source_conflict",
        TAKEN => "name_taken",
        PEER => "needs_update",
        artifacts::UNKNOWN => "unknown_folder",
        _ => return Err(result),
    };
    artifacts::artifact_result(g, result.0, code, result.1)
}

pub(in crate::gateway::projects) fn write(
    g: &mut Gateway,
    call: &Call,
    mut input: RequestBody,
    expected_checkout: Option<&str>,
) -> Result<Offer, Failure> {
    let mut op = input.operation_id.to_ascii_lowercase();
    if op.len() == 36
        && [8, 13, 18, 23]
            .iter()
            .all(|index| op.as_bytes()[*index] == b'-')
    {
        op.retain(|c| c != '-');
    }
    if !id_valid(&op) || input.items.is_empty() || input.items.len() > MAX_FILES {
        return Err(INVALID);
    }
    if input.package_id.is_empty() {
        if !valid_name(&input.name) || !input.expected_revision.is_empty() {
            return Err(INVALID);
        }
    } else if !input.name.is_empty()
        || !id_valid(&input.package_id)
        || !valid_digest(&input.expected_revision)
    {
        return Err(INVALID);
    }
    let directory = artifacts::known_checkout(g, call, &input.directory)?;
    let identity = artifacts::folder_key(&directory)?;
    if expected_checkout.is_some_and(|expected| expected != identity) {
        return Err(CHANGED);
    }
    let node = mesh::node_id(g.db)?;
    input.directory = directory.to_str().ok_or(INVALID)?.into();
    input.operation_id = op;
    if !rename::clean(&input.directory) {
        return Err(INVALID);
    }
    input.items.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    if input.items.windows(2).any(|p| p[0].id == p[1].id) {
        return Err(INVALID);
    }
    let request = digest(&json_string(&input)?);
    let key = snapshot::sha256(format!("{node}\0{identity}\0{}", input.operation_id).as_bytes());
    if let Some(result) = replay(g.db, &key, &request)? {
        return Ok(result);
    }
    peers(g.db, &node)?;
    let _guard = checkout::mutation_lock(g.archive.home, &directory).map_err(|_| CHANGED)?;
    if artifacts::folder_key(&directory)? != identity {
        return Err(CHANGED);
    }
    let available = inventory::discover(&directory)?;
    let mut source = Source {
        checkout: identity,
        items: Vec::new(),
    };
    let mut files = Vec::new();
    for selection in &input.items {
        let item = available
            .iter()
            .find(|item| item.id == selection.id)
            .ok_or(CHANGED)?;
        if item.content_hash.is_empty() {
            return Err(CONFLICT);
        }
        if item.content_hash != selection.content_hash {
            return Err(CHANGED);
        }
        if !rename::clean(&item.id)
            || !tree::portable(&item.name)
            || item.paths.iter().any(|path| !tree::portable(path))
        {
            return Err(INVALID);
        }
        source.items.push(Item {
            id: item.id.clone(),
            paths: item.paths.clone(),
            content_hash: item.content_hash.clone(),
        });
        files.extend(item.files.iter().cloned());
    }
    if artifacts::folder_key(&directory)? != source.checkout {
        return Err(CHANGED);
    }
    transaction(g.db, true, |db| {
        if let Some(result) = replay(db, &key, &request)? {
            return Ok(result);
        }
        let (id, name, prior) = if input.package_id.is_empty() {
            if heads(db)?.iter().any(|(offer, _)| offer.name == input.name) {
                return Err(TAKEN);
            }
            let mut id = [0; 16];
            getrandom::fill(&mut id).map_err(|_| UNAVAILABLE)?;
            (
                id.iter().map(|b| format!("{b:02x}")).collect(),
                input.name.clone(),
                None,
            )
        } else {
            if delete::find_tombstone(db, &text_param(&input.package_id))?.is_some() {
                return Err(REMOVED);
            }
            let head = heads(db)?
                .into_iter()
                .find(|(offer, _)| offer.id == input.package_id)
                .ok_or(CHANGED)?;
            if head.0.revision != input.expected_revision
                || head.1.source_node != node
                || head.1.project != input.directory
                || head.1.saved_package.checkout != source.checkout
            {
                return Err(CHANGED);
            }
            (input.package_id.clone(), head.0.name, Some(head.1))
        };
        let tree = normalized(&name, files)?;
        let tree_id = capture::store_object(db, json_string(&tree)?)?;
        let module = format!("library/{id}");
        let url = format!("agentpack-library:{id}@{tree_id}");
        let cache_key = snapshot::sha256(url.as_bytes());
        let package_id = packages::store_pin(
            db,
            json!({"module": module,"direct":true,"commit":tree_id,"content_hash":tree.content_hash,"kind":"plugin","url":url,"owner":"library","repo":id,"cache_key":cache_key,"name":name}),
            &node,
            &input.directory,
        )?;
        let created_at = std::time::SystemTime::now().into();
        let changed = prior.as_ref().is_none_or(|rev| {
            rev.package_ids != [package_id.as_str()] || rev.saved_package.items != source.items
        });
        let revision = if changed {
            let lock = format!(
                "lockfile_version = 3\n\n[[packages]]\nmodule = {module:?}\ndirect = true\nkind = \"plugin\"\nurl = {url:?}\nowner = \"library\"\nrepo = {id:?}\ncommit = {tree_id:?}\ncache_key = {cache_key:?}\ncontent_hash = {:?}\nname = {name:?}\n",
                tree.content_hash
            );
            let revision = Revision {
                saved_package: source,
                id: String::new(),
                schema: 1,
                agentpack_id: id.clone(),
                parent_ids: prior
                    .as_ref()
                    .map(|rev| vec![rev.id.clone()])
                    .unwrap_or_default(),
                manifest: format!("[dependencies]\n{module:?} = {{ commit = {tree_id:?} }}\n"),
                lock,
                package_ids: vec![package_id],
                source_node: node.clone(),
                project: input.directory,
                created_at,
            };
            capture::store_object(db, json_string(revision)?)?
        } else {
            prior.as_ref().ok_or(CHANGED)?.id.clone()
        };
        if prior.is_none() {
            let pack = rename::Agentpack {
                id,
                name,
                revisions: vec![revision.clone()],
                heads: vec![revision.clone()],
            };
            rename::write_name(db, &pack, &node, created_at)?;
        }
        capture::store_object(
            db,
            json_string(Operation {
                object_type: "saved-package-operation".into(),
                schema: 1,
                key,
                request,
                revision: revision.clone(),
                changed,
            })?,
        )?;
        offer(db, &revision, changed).map(|(offer, _)| offer)
    })
}

fn normalized(name: &str, mut files: Vec<TreeFile>) -> Result<Tree, Failure> {
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    let claude = format!("{{\"name\":{name:?}}}\n").into_bytes();
    let (result, [stubs]) = pm
        .invoke(ap_abi::OP_PM_MANIFEST_STUBS, &[&claude], 16384)
        .map_err(|_| UNAVAILABLE)?;
    let mut parts = stubs.split(|byte| *byte == 0);
    let codex = parts
        .next()
        .filter(|bytes| !bytes.is_empty())
        .ok_or(UNAVAILABLE)?
        .to_vec();
    let cursor = parts
        .next()
        .filter(|bytes| !bytes.is_empty())
        .ok_or(UNAVAILABLE)?
        .to_vec();
    if result != ap_abi::ERR_OK || parts.next().is_some() {
        return Err(UNAVAILABLE);
    }
    for (path, data) in [
        (".claude-plugin/plugin.json", claude),
        (".codex-plugin/plugin.json", codex),
        (".cursor-plugin/plugin.json", cursor),
    ] {
        files.push(TreeFile {
            path: path.into(),
            data,
            executable: false,
        });
    }
    if files.len() > MAX_FILES
        || files.iter().map(|file| file.data.len()).sum::<usize>() > MAX_BYTES
    {
        return Err(LARGE);
    }
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let mut paths = BTreeMap::<String, (&str, bool)>::new();
    for file in &files {
        if !tree::portable(&file.path) {
            return Err(CONFLICT);
        }
        let mut path = file.path.as_str();
        let mut leaf = true;
        loop {
            let folded = path.to_uppercase();
            if let Some((before, is_file)) = paths.insert(folded, (path, leaf)) {
                if before != path || is_file || leaf {
                    return Err(CONFLICT);
                }
            }
            let Some((parent, _)) = path.rsplit_once('/') else {
                break;
            };
            path = parent;
            leaf = false;
        }
    }
    Ok(Tree {
        object_type: "saved-package-tree".into(),
        schema: 1,
        content_hash: tree::digest(&files),
        files,
    })
}

fn id_valid(id: &str) -> bool {
    id.len() == 32 && valid_digest(&format!("{id}{id}"))
}

pub(in crate::gateway::projects) fn valid_name(name: &str) -> bool {
    static NAME: LazyLock<regex_lite::Regex> =
        LazyLock::new(|| regex_lite::Regex::new(r"^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$").unwrap());
    name.len() <= 48 && NAME.is_match(name) && rename::clean(name)
}

fn replay(db: &mut Handle, key: &str, request: &str) -> Result<Option<Offer>, Failure> {
    let latest = scalar(db, b"SELECT json_array(digest,body) FROM registry_objects WHERE json_extract(body,'$.object_type')='saved-package-operation' AND json_extract(body,'$.key')=? ORDER BY digest LIMIT 1", &[&text_param(key)])?;
    let Some(value) = latest else {
        return Ok(None);
    };
    let [id, body]: [String; 2] = serde_json::from_str(&value).map_err(|_| INVALID)?;
    verify(&id, &body)?;
    let operation: Operation = serde_json::from_str(&body).map_err(|_| INVALID)?;
    if operation.schema != 1 || operation.request != request {
        return Err(CHANGED);
    }
    offer(db, &operation.revision, operation.changed).map(|(offer, _)| Some(offer))
}

fn offer(db: &mut Handle, revision_id: &str, changed: bool) -> Result<(Offer, Revision), Failure> {
    let data = scalar(
        db,
        b"SELECT body FROM registry_objects WHERE digest=?",
        &[&text_param(revision_id)],
    )?
    .ok_or(MISSING)?;
    verify(revision_id, &data)?;
    let mut revision: Revision = serde_json::from_str(&data).map_err(|_| INVALID)?;
    if revision.schema != 1
        || !id_valid(&revision.agentpack_id)
        || revision.package_ids.len() != 1
        || json_string(&revision)? != data
    {
        return Err(INVALID);
    }
    revision.id = revision_id.into();
    let id = &revision.package_ids[0];
    let data = scalar(
        db,
        b"SELECT body FROM registry_objects WHERE digest=?",
        &[&text_param(id)],
    )?
    .ok_or(MISSING)?;
    let pin = packages::PackageRecord::decode(id.clone(), &data)?;
    let module = format!("library/{}", revision.agentpack_id);
    let url = format!("agentpack-library:{}@{}", revision.agentpack_id, pin.commit);
    if pin.module != module
        || pin.url != url
        || pin.cache_key != snapshot::sha256(url.as_bytes())
        || !valid_digest(&pin.commit)
        || !valid_name(&pin.name)
    {
        return Err(INVALID);
    }
    let spec = format!("{module}@{}", pin.commit);
    let offer = Offer {
        id: revision.agentpack_id.clone(),
        module,
        name: pin.name,
        revision: revision_id.into(),
        cache_key: pin.cache_key,
        commit: pin.commit,
        content_hash: pin.content_hash,
        spec,
        changed,
    };
    Ok((offer, revision))
}

pub(in crate::gateway::projects) fn heads(
    db: &mut Handle,
) -> Result<Vec<(Offer, Revision)>, Failure> {
    let mut found = Vec::new();
    bound_rows(db, DB_PREPARE, b"SELECT digest, json_extract(r.body,'$.agentpack_id') FROM registry_objects r WHERE json_type(r.body,'$.saved_package')='object' AND NOT EXISTS(SELECT 1 FROM registry_tombstones t WHERE json_extract(t.body,'$.agentpack_id')=json_extract(r.body,'$.agentpack_id')) AND NOT EXISTS(SELECT 1 FROM registry_objects s, json_each(s.body,'$.parent_ids') p WHERE json_type(s.body,'$.saved_package')='object' AND p.value=r.digest) ORDER BY 2,1", &[], 2, |row| {
        found.push((db_string(row)?, db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    let mut seen = BTreeSet::new();
    let mut conflict = BTreeSet::new();
    for (_, id) in &found {
        if !seen.insert(id.clone()) {
            conflict.insert(id.clone());
        }
    }
    let mut result = Vec::new();
    for (revision, id) in found {
        if conflict.contains(&id) {
            continue;
        }
        match offer(db, &revision, false) {
            Ok(value) => result.push(value),
            Err(MISSING) => (),
            Err(failure) => return Err(failure),
        }
    }
    result.sort_by(|(a, _), (b, _)| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    Ok(result)
}

fn peers(db: &mut Handle, node: &str) -> Result<(), Failure> {
    let mut ids = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT node_id FROM registry_peers WHERE removed=0 AND mesh=1 AND node_id<>?",
        &[&text_param(node)],
        1,
        |row| {
            ids.push(db_string(row)?);
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    if ids.is_empty() {
        return Ok(());
    }
    let resolve = mesh::resolve(db);
    let targets: Vec<_> = ids.iter().filter_map(|id| resolve(id)).collect();
    let deadline = Instant::now() + Duration::from_secs(5);
    for batch in targets.chunks(8) {
        let refusal = std::thread::scope(|scope| {
            let checks: Vec<_> = batch
                .iter()
                .map(|addr| {
                    scope.spawn(move || {
                        let timeout = deadline.saturating_duration_since(Instant::now());
                        if timeout.is_zero() {
                            return false;
                        }
                        let result = lifecycle::local_client(timeout)
                            .get(format!("http://{addr}/api/identity"))
                            .call();
                        let Ok(mut response) = result else {
                            return false;
                        };
                        if response.status() != 200 {
                            return true;
                        }
                        let body = response.body_mut().with_config().limit(4096).read_to_vec();
                        body.ok()
                            .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
                            .is_none_or(|identity| identity["saved_packages"] != true)
                    })
                })
                .collect();
            checks.into_iter().any(|join| join.join().unwrap_or(true))
        });
        if refusal {
            return Err(PEER);
        }
    }
    Ok(())
}

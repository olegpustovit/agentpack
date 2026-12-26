use super::{snapshot::Snapshot, *};
use crate::gateway::credentials::secrets::opt_base64_bytes;
use std::{collections::BTreeSet, io};

pub(super) const STALE: Failure = (
    409,
    "List the folder again and review the current selection.",
);
pub(super) const GIT: Failure = (
    409,
    "Resolve Git operations and keep selected paths clean and tracked before moving them.",
);
const UNAVAILABLE_MOVE: Failure = (
    409,
    "Move out and Put back require a standalone checkout and an unshared pack.",
);
pub(super) const CONFLICT: Failure = (409, "A selected item has a packaging conflict.");
pub(super) const BLOCKED: Failure = (
    503,
    "The Rust host cannot yet verify every staging mode for this move.",
);
const NOT_FOUND: Failure = (404, "The Library package was not found.");
const INVALID: Failure = (400, "Review the package name, selection, and operation ID.");

#[derive(Deserialize)]
struct Extract {
    #[serde(flatten)]
    edit: saved::RequestBody,
    #[serde(default)]
    preview_digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutBack {
    directory: String,
    operation_id: String,
    receipt: String,
    #[serde(default)]
    preview_digest: String,
}

#[derive(Serialize)]
struct Preview {
    preview_digest: String,
    paths: Vec<String>,
    package_name: String,
    definition: &'static str,
    modes: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct File {
    pub path: String,
    pub source: String,
    pub mode: u32,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct DefinitionFile {
    #[serde(with = "opt_base64_bytes")]
    pub bytes: Option<Vec<u8>>,
    pub mode: u32,
}

pub(in crate::gateway) fn extract(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    if !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    let input: Extract = read(request)?;
    let result = preview(g, call, input);
    finish(g, result)
}

fn preview(g: &mut Gateway, call: &Call, input: Extract) -> Result<Value, Failure> {
    let mut edit = input.edit;
    edit.operation_id = operation(&edit.operation_id).ok_or(INVALID)?;
    if edit.items.is_empty() || edit.items.len() > tree::MAX_FILES {
        return Err(INVALID);
    }
    let directory = known_checkout(g, call, &edit.directory)?;
    let requested_directory = std::mem::replace(
        &mut edit.directory,
        directory.to_string_lossy().into_owned(),
    );
    #[cfg(not(unix))]
    drop(requested_directory);
    let home = g.archive.home;
    let node = mesh::node_id(g.db)?;
    let key = checkout::key(&directory, &node).ok_or(UNKNOWN)?;
    let (_, repo) = checkout::definition(&directory);
    let folded = repo.is_none();
    let root = repo
        .map(Path::to_owned)
        .unwrap_or_else(|| checkout::folded_root(home, &key));
    edit.items.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    if edit.items.windows(2).any(|pair| pair[0].id == pair[1].id) {
        return Err(INVALID);
    }
    #[cfg(unix)]
    let _move = transaction::lock(home, &directory)?;
    #[cfg(unix)]
    let request = snapshot::sha256(json_string(&edit)?.as_bytes());
    #[cfg(unix)]
    if let Some(result) = transaction::recover(
        g,
        &directory,
        &root,
        &edit.operation_id,
        &request,
        &input.preview_digest,
    )? {
        return Ok(result);
    }
    if !allow_extract(g.db, home, &directory, &node, &key)? {
        return Err(UNAVAILABLE_MOVE);
    }
    #[cfg(target_os = "macos")]
    warm_renderers();
    let guard = checkout::mutation_lock(home, &root).map_err(|_| STALE)?;
    let checkout_guard = (root != directory)
        .then(|| checkout::mutation_lock(home, &directory))
        .transpose()
        .map_err(|_| STALE)?;
    let id = folder_key(&directory)?;
    let name = if edit.package_id.is_empty() {
        if !edit.expected_revision.is_empty() || !saved::valid_name(&edit.name) {
            return Err(INVALID);
        }
        edit.name.clone()
    } else {
        if !edit.name.is_empty() {
            return Err(INVALID);
        }
        let (offer, _) = saved::heads(g.db)?
            .into_iter()
            .find(|(offer, _)| offer.id == edit.package_id)
            .ok_or(NOT_FOUND)?;
        if offer.revision != edit.expected_revision {
            return Err(STALE);
        }
        offer.name
    };
    let items = inventory::discover(&directory)?;
    let mut files = Vec::new();
    let mut visible = BTreeMap::new();
    #[cfg(unix)]
    let mut worktree = Vec::new();
    let mut chosen = Vec::new();
    for selection in &edit.items {
        let item = items
            .iter()
            .find(|item| item.id == selection.id)
            .ok_or(STALE)?;
        if item.content_hash != selection.content_hash || item.content_hash.is_empty() {
            return Err(STALE);
        }
        chosen.push(saved::Item {
            id: item.id.clone(),
            paths: item.paths.clone(),
            content_hash: item.content_hash.clone(),
        });
        for path in &item.paths {
            let portable = path.split_once('/').ok_or(STALE)?.1;
            for file in &item.files {
                let suffix = file.path.strip_prefix(portable).ok_or(STALE)?;
                let target = format!("{path}{suffix}");
                let (data, executable) =
                    tree::read(&directory, Path::new(&target), tree::MAX_BYTES)
                        .map_err(|_| STALE)?;
                if data != file.data || executable != file.executable {
                    return Err(STALE);
                }
                let mode = pack::journal::mode(&directory.join(&target), true)?;
                #[cfg(unix)]
                worktree.push(worktree::Edit {
                    path: target.clone(),
                    mode,
                    bytes: data,
                });
                files.push(File {
                    path: target,
                    source: file.path.clone(),
                    mode,
                });
                visible.insert(file.path.clone(), true);
            }
        }
    }
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let paths: Vec<_> = files.iter().map(|file| file.path.clone()).collect();
    let index = git::clean_index(&directory, &paths)?;
    let head = git::head(&directory).ok_or(GIT)?;
    let before = definition(&root, Snapshot::read(&root)?)?;
    if let Some(lock) = before[1].bytes.as_deref() {
        if !inventory::providers(&mut pm()?, home, lock, chosen.iter().map(|item| item.id.as_str()), None).map_err(|_| CONFLICT)? {
            return Err(CONFLICT);
        }
    }
    let declared = declared_modes(before[0].bytes.as_deref())?;
    let modes = with_default(declared);
    // The fingerprint covers the same original files, index, mode and checkout identity as the review.
    let review = serde_json::json!({"directory":directory,"root":root,"key":key,"identity":id,"head":head.trim(),"index":index,"before":before,"files":files,"visible":visible,"items":chosen,"modes":modes,"request":edit});
    let digest = snapshot::sha256(json_string(review)?.as_bytes());
    if !input.preview_digest.is_empty() {
        if input.preview_digest != digest {
            return Err(STALE);
        }
        drop(checkout_guard);
        drop(guard);
        #[cfg(not(unix))]
        return Err(BLOCKED);
        #[cfg(unix)]
        {
            worktree.sort_unstable_by(|a, b| a.path.cmp(&b.path));
            let entries = git::entries(&index, &paths)?;
            for file in &worktree {
                git::verify_blob(
                    file.mode,
                    &file.bytes,
                    *entries.get(file.path.as_str()).ok_or(GIT)?,
                )?;
            }
            // Go saves the package before staging. Retrying the same operation reuses its revision.
            let operation = edit.operation_id.clone();
            // Session history can store the original spelling of a symlinked checkout.
            edit.directory = requested_directory;
            let offer = saved::write(g, call, edit, Some(&id))?;
            let mut pm = pm()?;
            let proposed = proposal(&mut pm, home, &directory, &before, &offer.spec, false)?;
            let destination = destination(g, directory, root, id, folded, &key)?;
            return transaction::apply(
                g,
                transaction::Record {
                    version: 1,
                    directory: destination,
                    receipt: operation.clone(),
                    operation,
                    request,
                    review: digest,
                    head: head.trim().into(),
                    phase: String::new(),
                    returning: false,
                    package: value(offer)?,
                    items: chosen,
                    files,
                    modes,
                    index_before: index,
                    index_after: String::new(),
                    before,
                    closing_receipt: String::new(),
                    after: Default::default(),
                    publication: Vec::new(),
                    worktree,
                },
                &mut pm,
                proposed,
            );
        }
    }
    value(Preview {
        preview_digest: digest,
        paths,
        package_name: name,
        definition: if folded { "folded" } else { "repo" },
        modes,
    })
}

pub(in crate::gateway) fn put_back_outcome(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    if !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    #[cfg(unix)]
    {
        let directory = known_checkout(g, call, call.arg("directory").ok_or(INVALID)?)?;
        let receipt = operation(call.arg("receipt").ok_or(INVALID)?).ok_or(INVALID)?;
        let id = operation(call.arg("operation_id").ok_or(INVALID)?)
            .filter(|id| id != &receipt)
            .ok_or(INVALID)?;
        let review = call.arg("preview_digest").ok_or(INVALID)?;
        let restored = match transaction::read_receipt(g.archive.home, &directory, &id)? {
            Some(record) if record.returning && record.closing_receipt == receipt && record.review == review => record.committed(),
            Some(_) => return Err(STALE),
            None => false,
        };
        json(serde_json::json!({"restored": restored}))
    }
    #[cfg(not(unix))]
    Err(BLOCKED)
}

pub(in crate::gateway) fn put_back(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    if !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    let input: PutBack = read(request)?;
    let receipt = operation(&input.receipt).ok_or(INVALID)?;
    let operation = operation(&input.operation_id)
        .filter(|id| id != &receipt)
        .ok_or(INVALID)?;
    let checkout = match known_checkout(g, call, &input.directory) {
        Ok(path) => path,
        Err(failure) => return finish(g, Err(failure)),
    };
    let result = preview_put_back(g, &checkout, &receipt, &operation, &input.preview_digest);
    finish(g, result)
}

fn preview_put_back(
    g: &mut Gateway,
    directory: &Path,
    receipt: &str,
    operation: &str,
    expected: &str,
) -> Result<Value, Failure> {
    let home = g.archive.home;
    let node = mesh::node_id(g.db)?;
    let key = checkout::key(directory, &node).ok_or(UNKNOWN)?;
    let root = packages::definition(home, directory, &node)?;
    #[cfg(unix)]
    let _move = transaction::lock(home, directory)?;
    #[cfg(unix)]
    let request = snapshot::sha256(
        json_string(["put-back", &directory.to_string_lossy(), operation, receipt])?.as_bytes(),
    );
    #[cfg(unix)]
    if let Some(result) = transaction::recover(g, directory, &root, operation, &request, expected)?
    {
        return Ok(result);
    }
    if !allow_extract(g.db, home, directory, &node, &key)? {
        return Err(UNAVAILABLE_MOVE);
    }
    let identity = folder_key(directory)?;
    let dir_id = snapshot::sha256(directory.to_string_lossy().as_bytes());
    let receipts = home.join("registry/transactions/artifacts").join(dir_id);
    let path = receipts.join(format!("{receipt}.json"));
    let data = match checkout::metadata(&path, 64 << 20) {
        Ok(data) => data,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(NOT_FOUND),
        Err(_) => return Err(STALE),
    };
    let record: Value = serde_json::from_slice(&data).map_err(|_| STALE)?;
    if record["Receipt"] != receipt
        || record["Returning"] != false
        || !matches!(record["Phase"].as_str(), Some("done" | "reload"))
        || record["Directory"]["Identity"] != identity
        || record["Directory"]["Checkout"].as_str().map(Path::new) != Some(directory)
    {
        return Err(STALE);
    }
    if record["Directory"]["Root"].as_str().map(Path::new) != Some(&root) {
        return Err(STALE);
    }
    #[cfg(target_os = "macos")]
    warm_renderers();
    let files = record["Files"].as_array().ok_or(STALE)?;
    let items: Vec<saved::Item> = serde_json::from_value(record["Items"].clone()).map_err(|_| STALE)?;
    if items.is_empty() || items.len() > tree::MAX_FILES { return Err(STALE); }
    git::idle(directory)?;
    let mut paths = Vec::new();
    for file in files {
        let name = file["path"]
            .as_str()
            .filter(|name| tree::portable(name))
            .ok_or(STALE)?;
        if !directory
            .join(name)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Err(STALE);
        }
        #[cfg(unix)]
        if tree::parent(directory, Path::new(name), false).is_err_and(|e| e.kind() != io::ErrorKind::NotFound) {
            return Err(STALE);
        }
        paths.push(name.to_owned());
    }
    if items.iter().filter(|item| item.id.starts_with("skill:")).flat_map(|item| &item.paths)
        .any(|path| !tree::portable(path) || !directory.join(path).symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound)) {
        return Err(STALE);
    }
    if paths.is_empty()
        || paths.len() > tree::MAX_FILES
        || paths.windows(2).any(|two| two[0] >= two[1])
        || !git::selected_index(directory, &paths)?.is_empty()
    {
        return Err(STALE);
    }
    let snapshot = Snapshot::read(&root)?;
    let id = record["Package"]["id"].as_str().ok_or(STALE)?;
    let module = format!(
        "library/{}",
        self::operation(id)
            .filter(|canonical| canonical == id)
            .ok_or(STALE)?
    );
    let commit = record["Package"]["commit"].as_str().ok_or(STALE)?;
    let name = record["Package"]["name"]
        .as_str()
        .filter(|name| saved::valid_name(name))
        .ok_or(STALE)?;
    let cache_key = snapshot::sha256(format!("agentpack-library:{id}@{commit}").as_bytes());
    let hash = record["Package"]["content_hash"].as_str().ok_or(STALE)?;
    if record["Package"]["module"] != module || record["Package"]["cache_key"] != cache_key {
        return Err(STALE);
    }
    let lock = snapshot.lock.as_deref().ok_or(STALE)?;
    let mut pm = pm()?;
    if !super::super::library::packages::decode_lock(&mut pm, lock)?
        .iter()
        .any(|pin| {
            pin["module"] == module
                && pin["commit"] == commit
                && pin["cacheKey"] == cache_key
                && pin["contentHash"] == hash
        })
    {
        return Err(STALE);
    }
    if !inventory::providers(&mut pm, home, lock, items.iter().map(|item| item.id.as_str()), Some(&module)).map_err(|_| CONFLICT)? {
        return Err(CONFLICT);
    }
    let index_after = git::head_index(directory, &paths)?;
    if !index_after.is_empty() && record["IndexBefore"].as_str() != Some(index_after.as_str()) { return Err(STALE); }
    let modes = with_default(declared_modes(snapshot.manifest.as_deref())?);
    let head = git::head(directory).ok_or(GIT)?;
    let selection = serde_json::json!({"receipt":record,"operation":operation,"head":head,"snapshot":snapshot.digest(&root,receipt)});
    let digest = snapshot::sha256(json_string(selection)?.as_bytes());
    let folded = root != directory;
    if !expected.is_empty() {
        if expected != digest {
            return Err(STALE);
        }
        #[cfg(not(unix))]
        return Err(BLOCKED);
        #[cfg(unix)]
        {
            let extract = transaction::receipts(home, directory)?
                .into_iter()
                .find(|record| record.receipt == receipt)
                .ok_or(STALE)?;
            let before = definition(&root, snapshot)?;
            let proposed = proposal(
                &mut pm,
                home,
                directory,
                &before,
                &format!("{module}@{commit}"),
                true,
            )?;
            let indexed = git::entries(&index_after, &paths)?;
            let cache = home.join("cache").join(cache_key);
            let mut worktree = Vec::new();
            for file in &extract.files {
                let (bytes, executable) =
                    tree::read(&cache, Path::new(&file.source), tree::MAX_BYTES)
                        .map_err(|_| STALE)?;
                if executable != (file.mode & 0o111 != 0) {
                    return Err(STALE);
                }
                if let Some(entry) = indexed.get(file.path.as_str()) {
                    git::verify_blob(file.mode, &bytes, *entry)?;
                }
                worktree.push(worktree::Edit {
                    path: file.path.clone(),
                    mode: file.mode,
                    bytes,
                });
            }
            let destination = destination(g, directory.into(), root, identity, folded, &key)?;
            return transaction::apply(
                g,
                transaction::Record {
                    version: 1,
                    directory: destination,
                    operation: operation.into(),
                    receipt: receipt.into(),
                    closing_receipt: receipt.into(),
                    request,
                    review: digest,
                    head: head.trim().into(),
                    phase: String::new(),
                    returning: true,
                    package: extract.package,
                    items: extract.items,
                    files: extract.files,
                    modes,
                    index_before: String::new(),
                    index_after,
                    before,
                    after: Default::default(),
                    publication: Vec::new(),
                    worktree,
                },
                &mut pm,
                proposed,
            );
        }
    }
    value(Preview {
        preview_digest: digest,
        paths,
        package_name: name.to_owned(),
        definition: if folded { "folded" } else { "repo" },
        modes,
    })
}

#[cfg(unix)]
fn destination(
    g: &mut Gateway,
    checkout: PathBuf,
    root: PathBuf,
    identity: String,
    folded: bool,
    key: &str,
) -> Result<transaction::Destination, Failure> {
    let (parent, row) = if folded {
        let parent = pack::moves::clean_mirror(&root)?.unwrap_or_default();
        let state = pack::status(g.db, g.archive.home, key, &checkout)?;
        let id = if state.agentpack_id.is_empty() {
            pack::keyed_id(key)
        } else {
            state.agentpack_id
        };
        let name = checkout
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("agentpack");
        (
            parent,
            serde_json::json!({"Key":key, "AgentpackID":id, "Location":"agentpack", "Name":name}),
        )
    } else {
        (String::new(), Value::Null)
    };
    Ok(transaction::Destination {
        checkout,
        root,
        identity,
        folded,
        parent,
        row,
    })
}

fn value(body: impl Serialize) -> Result<Value, Failure> {
    serde_json::to_value(body).map_err(|_| FAILED)
}

fn definition(root: &Path, snapshot: Snapshot) -> Result<[DefinitionFile; 2], Failure> {
    let mut before = [DefinitionFile::default(), DefinitionFile::default()];
    for ((field, data), name) in before
        .iter_mut()
        .zip([snapshot.manifest, snapshot.lock])
        .zip(pack::journal::NAMES)
    {
        field.mode = pack::journal::mode(&root.join(name), data.is_some())?;
        field.bytes = data;
    }
    Ok(before)
}

#[cfg(target_os = "macos")]
pub(super) fn warm_renderers() {
    use std::sync::Once;
    static WARM: Once = Once::new();
    // Overlap dyld's first-load validation with artifact review. Apply still checks the pins.
    WARM.call_once(|| {
        let report = || crate::state::obs::command_failure(&["artifact-renderers".into()]);
        if std::thread::Builder::new()
            .name("artifact-renderers".into())
            .spawn(move || {
                let mut failed = false;
                for harness in &crate::launch::registry::HARNESSES {
                    failed |= libraries::load_pinned(&format!("harness_{}", harness.target())).is_err();
                }
                if failed {
                    report();
                }
            })
            .is_err()
        {
            report();
        }
    });
}

fn pm() -> Result<Handle, Failure> {
    libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)
}

#[cfg(unix)]
fn proposal(
    pm: &mut Handle,
    home: &Path,
    directory: &Path,
    before: &[DefinitionFile; 2],
    spec: &str,
    returning: bool,
) -> Result<[Vec<u8>; 2], Failure> {
    crate::cli::definition::artifact_definition(
        pm,
        home,
        directory,
        before.each_ref().map(|file| file.bytes.as_deref()),
        spec,
        returning,
    )
    .map_err(|_| BLOCKED)
}

fn declared_modes(manifest: Option<&[u8]>) -> Result<BTreeSet<String>, Failure> {
    let mut names = BTreeSet::new();
    if let Some(data) = manifest {
        let project: Value = toml_edit::de::from_slice(data).map_err(|_| UNAVAILABLE_MOVE)?;
        if let Some(modes) = project.get("modes") {
            names.extend(modes.as_object().ok_or(UNAVAILABLE_MOVE)?.keys().cloned());
        }
    }
    Ok(names)
}

fn with_default(mut names: BTreeSet<String>) -> Vec<String> {
    names.insert("default".into());
    names.into_iter().collect()
}

fn finish(g: &Gateway, result: Result<Value, Failure>) -> Result<Reply, Failure> {
    let error = match result {
        Ok(preview) => return super::super::json(preview),
        Err(failure) => failure,
    };
    let code = match error {
        STALE => "source_changed",
        UNKNOWN => "unknown_folder",
        NOT_FOUND => "not_found",
        INVALID => "invalid_input",
        BLOCKED => "staging_unavailable",
        GIT | UNAVAILABLE_MOVE => "source_conflict",
        (409, _) => "source_conflict",
        _ => return Err(error),
    };
    artifact_result(g, error.0, code, error.1)
}

pub(super) fn operation(raw: &str) -> Option<String> {
    let mut id = raw.to_ascii_lowercase();
    if id.len() == 36
        && [8, 13, 18, 23]
            .iter()
            .all(|index| id.as_bytes()[*index] == b'-')
    {
        id.retain(|c| c != '-');
    }
    (id.len() == 32 && id.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))).then_some(id)
}

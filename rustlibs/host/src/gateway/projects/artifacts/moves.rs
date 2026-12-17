use super::{snapshot::Snapshot, *};
use crate::gateway::credentials::secrets::opt_base64_bytes;
use std::{collections::BTreeSet, io};

const STALE: Failure = (
    409,
    "List the folder again and review the current selection.",
);
const GIT: Failure = (
    409,
    "Resolve Git operations and keep selected paths clean and tracked before moving them.",
);
const UNAVAILABLE_MOVE: Failure = (
    409,
    "Move out and Put back require a standalone checkout and an unshared pack.",
);
const BLOCKED: Failure = (
    503,
    "The Rust host cannot yet verify every staging mode for this move.",
);
const NOT_FOUND: Failure = (404, "The Library package was not found.");
const INVALID: Failure = (400, "Review the package name, selection, and operation ID.");

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
struct Edit {
    directory: String,
    items: Vec<Selection>,
    operation_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    package_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    expected_revision: String,
}

#[derive(Deserialize, Serialize)]
struct Selection {
    id: String,
    content_hash: String,
}

#[derive(Deserialize)]
struct Extract {
    #[serde(flatten)]
    edit: Edit,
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

#[derive(Serialize)]
struct File {
    path: String,
    source: String,
    mode: u32,
}

#[derive(Default, Serialize)]
struct DefinitionFile {
    #[serde(with = "opt_base64_bytes")]
    bytes: Option<Vec<u8>>,
    mode: u32,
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
    let result = preview(g, input);
    finish(g, result)
}

fn preview(g: &mut Gateway, input: Extract) -> Result<Preview, Failure> {
    let mut edit = input.edit;
    edit.operation_id = operation(&edit.operation_id).ok_or(INVALID)?;
    if edit.items.is_empty() || edit.items.len() > tree::MAX_FILES {
        return Err(INVALID);
    }
    let directory = known_checkout(g.db, &edit.directory)?;
    edit.directory = directory.to_string_lossy().into_owned();
    let home = g.archive.home;
    let node = mesh::node_id(g.db)?;
    let key = checkout::key(&directory, &node).ok_or(UNKNOWN)?;
    if !allow_extract(g.db, home, &directory, &node, &key)? {
        return Err(UNAVAILABLE_MOVE);
    }
    let (_, repo) = checkout::definition(&directory);
    let folded = repo.is_none();
    let root = repo
        .map(Path::to_owned)
        .unwrap_or_else(|| checkout::folded_root(home, &key));
    let _guard = checkout::mutation_lock(home, &root).map_err(|_| STALE)?;
    let _checkout = (root != directory)
        .then(|| checkout::mutation_lock(home, &directory))
        .transpose()
        .map_err(|_| STALE)?;
    let id = folder_key(&directory)?;
    edit.items.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    if edit.items.windows(2).any(|pair| pair[0].id == pair[1].id) {
        return Err(INVALID);
    }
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
        let portable = format!("skills/{}", item.name);
        for path in &item.paths {
            for file in &item.files {
                let target = format!(
                    "{path}{}",
                    file.path.strip_prefix(&portable).unwrap_or_default()
                );
                let (data, executable) =
                    tree::read(&directory, Path::new(&target), tree::MAX_BYTES)
                        .map_err(|_| STALE)?;
                if data != file.data || executable != file.executable {
                    return Err(STALE);
                }
                let mode = pack::journal::mode(&directory.join(&target), true)?;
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
    let index = clean_index(&directory, &paths)?;
    let head = checkout::git(&directory, &["rev-parse", "--verify", "HEAD"]).ok_or(GIT)?;
    let snapshot = Snapshot::read(&root)?;
    let mut before = [DefinitionFile::default(), DefinitionFile::default()];
    for ((field, data), name) in before
        .iter_mut()
        .zip([snapshot.manifest, snapshot.lock])
        .zip(pack::journal::NAMES)
    {
        field.mode = pack::journal::mode(&root.join(name), data.is_some())?;
        field.bytes = data;
    }
    if !packages::read_packages(home, &directory, &node)?.is_empty() {
        return Err((409, "A selected item has a packaging conflict."));
    }
    let declared = declared_modes(before[0].bytes.as_deref())?;
    // shortcut: authored .agents resources need the shared mode projection before review.
    if !declared.is_empty() && files.iter().any(|file| file.path.starts_with(".agents/")) {
        return Err(UNAVAILABLE_MOVE);
    }
    let modes = with_default(declared);
    // The fingerprint covers the same original files, index, mode and checkout identity as the review.
    let review = serde_json::json!({"directory":directory,"root":root,"key":key,"identity":id,"head":head.trim(),"index":index,"before":before,"files":files,"visible":visible,"items":chosen,"modes":modes,"request":edit});
    let digest = snapshot::sha256(json_string(review)?.as_bytes());
    if !input.preview_digest.is_empty() {
        if input.preview_digest != digest {
            return Err(STALE);
        }
        return Err(BLOCKED);
    }
    Ok(Preview {
        preview_digest: digest,
        paths,
        package_name: name,
        definition: if folded { "folded" } else { "repo" },
        modes,
    })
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
    let checkout = match known_checkout(g.db, &input.directory) {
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
) -> Result<Preview, Failure> {
    let home = g.archive.home;
    let node = mesh::node_id(g.db)?;
    let key = checkout::key(directory, &node).ok_or(UNKNOWN)?;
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
    let root = packages::definition(home, directory, &node)?;
    if record["Directory"]["Root"].as_str().map(Path::new) != Some(&root) {
        return Err(STALE);
    }
    let files = record["Files"].as_array().ok_or(STALE)?;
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
        paths.push(name.to_owned());
    }
    if paths.is_empty()
        || paths.len() > tree::MAX_FILES
        || paths.windows(2).any(|two| two[0] >= two[1])
        || !git_paths(directory, &["ls-files", "--stage", "-z"], &paths)?.is_empty()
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
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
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
    let modes = with_default(declared_modes(snapshot.manifest.as_deref())?);
    let selection = serde_json::json!({"receipt":record,"operation":operation,"head":checkout::git(directory,&["rev-parse","--verify","HEAD"]).ok_or(GIT)?,"snapshot":snapshot.digest(&root,receipt)});
    let digest = snapshot::sha256(json_string(selection)?.as_bytes());
    if !expected.is_empty() {
        if expected != digest {
            return Err(STALE);
        }
        return Err(BLOCKED);
    }
    Ok(Preview {
        preview_digest: digest,
        paths,
        package_name: name.to_owned(),
        definition: if root == directory { "repo" } else { "folded" },
        modes,
    })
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

fn finish(g: &Gateway, result: Result<Preview, Failure>) -> Result<Reply, Failure> {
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

fn operation(raw: &str) -> Option<String> {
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

fn clean_index(directory: &Path, paths: &[String]) -> Result<String, Failure> {
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
        "index.lock",
    ] {
        if !directory
            .join(".git")
            .join(name)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Err(GIT);
        }
    }
    let index = git_paths(directory, &["ls-files", "--stage", "-z"], paths)?;
    let mut found = BTreeSet::new();
    for entry in index.split_terminator('\0') {
        let (meta, name) = entry.split_once('\t').ok_or(GIT)?;
        if !(meta.starts_with("100644 ") || meta.starts_with("100755 "))
            || !meta.ends_with(" 0")
            || !found.insert(name)
        {
            return Err(GIT);
        }
    }
    if found.len() != paths.len() || !paths.iter().all(|path| found.contains(path.as_str())) {
        return Err(GIT);
    }
    if git_paths(directory, &["ls-files", "-v", "-z"], paths)?
        .split_terminator('\0')
        .any(|entry| !entry.starts_with("H "))
    {
        return Err(GIT);
    }
    for diff in [
        &[
            "diff",
            "--cached",
            "--ita-visible-in-index",
            "--name-only",
            "--no-renames",
            "-z",
        ][..],
        &["diff", "--name-only", "--no-renames", "-z"][..],
    ] {
        if !git_paths(directory, diff, paths)?.is_empty() {
            return Err(GIT);
        }
    }
    Ok(index)
}

fn git_paths(directory: &Path, args: &[&str], paths: &[String]) -> Result<String, Failure> {
    let mut result = String::new();
    for chunk in paths.chunks(10) {
        let mut arguments = Vec::with_capacity(args.len() + 2 + chunk.len());
        arguments.push("--literal-pathspecs");
        arguments.extend_from_slice(args);
        arguments.push("--");
        arguments.extend(chunk.iter().map(String::as_str));
        result.push_str(&checkout::git(directory, &arguments).ok_or(GIT)?);
    }
    Ok(result)
}

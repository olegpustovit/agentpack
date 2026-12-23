//! Project pack state shared by the gateway and the standalone CLI.
use super::{apps_config, checkout, snapshot::Snapshot, *};

mod eject;
pub(super) mod journal;
pub(super) mod moves;
pub(super) mod promote;
pub(in crate::gateway) use moves::serve as move_pack;
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Serialize)]
pub(super) struct Pack {
    pub(super) location: String,
    state: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) agentpack_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    definition_root: Option<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) heads: Vec<String>,
    added: usize,
    changed: usize,
    removed: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    preview_digest: String,
}

impl Pack {
    pub(super) fn from_repository(repo: Option<&Path>) -> Self {
        Self {
            location: if repo.is_some() { "repo" } else { "none" }.into(),
            state: if repo.is_some() { "ejected" } else { "none" },
            agentpack_id: String::new(),
            definition_root: repo.map(Path::to_owned),
            heads: Vec::new(),
            added: 0,
            changed: 0,
            removed: 0,
            preview_digest: String::new(),
        }
    }
}

pub(super) fn status(
    db: &mut Handle,
    home: &Path,
    key: &str,
    directory: &Path,
) -> Result<Pack, Failure> {
    let (_, repo) = checkout::definition(directory);
    let mut result = Pack::from_repository(repo);
    if key.is_empty() {
        return Ok(result);
    }
    let Some(row) = scalar(
        db,
        b"SELECT json_array(location, agentpack_id) FROM project_packs WHERE key=?",
        &[&text_param(key)],
    )?
    else {
        if repo.is_none() {
            let config = apps_config::stored_config(db, key)?;
            if !config.apps.is_empty() || !config.env.is_empty() {
                let root = checkout::definition(directory).0.unwrap_or(directory);
                let heads = heads(db, &keyed_id(key))?;
                result.preview_digest =
                    moves::preview(db, root, key, "", heads.first().map_or("", String::as_str))?;
                result.location = "agentpack".into();
                result.state = "folded";
            }
        }
        return Ok(result);
    };
    let [location, id]: [String; 2] = serde_json::from_str(&row).map_err(|_| UNAVAILABLE)?;
    if !matches!(location.as_str(), "repo" | "agentpack") {
        return Err(UNAVAILABLE);
    }
    let folded = checkout::folded_root(home, key);
    result.heads = heads(db, &id)?;
    result.state = match (location.as_str(), repo) {
        ("agentpack", _) if result.heads.len() > 1 => "conflict",
        ("agentpack", _) => "folded",
        (_, None) => "missing_here",
        _ => "ejected",
    };
    if let ("agentpack", Some(repo), [head]) = (location.as_str(), repo, result.heads.as_slice()) {
        match super::library::capture::revision(db, head)
            .and_then(|revision| super::library::compare_checkout(repo, &revision))
        {
            Ok((same, [added, changed, removed])) => {
                if !same {
                    result.state = "conflict";
                }
                result.added = added;
                result.changed = changed;
                result.removed = removed;
            }
            Err(_) => result.state = "conflict",
        }
    }
    result.preview_digest = moves::preview(
        db,
        checkout::definition(directory).0.unwrap_or(directory),
        key,
        &location,
        result.heads.first().map_or("", String::as_str),
    )?;
    result.location = location;
    result.agentpack_id = id;
    result.definition_root = Some(repo.map_or(folded, Path::to_owned));
    Ok(result)
}

fn heads(db: &mut Handle, id: &str) -> Result<Vec<String>, Failure> {
    let mut heads = Vec::new();
    let sql = b"SELECT r.digest FROM registry_objects r WHERE json_extract(r.body,'$.agentpack_id')=?1 AND json_type(r.body,'$.manifest') IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM registry_tombstones t WHERE json_extract(t.body,'$.agentpack_id')=?1)
        AND NOT EXISTS(SELECT 1 FROM registry_objects c,json_each(c.body,'$.parent_ids') p WHERE json_extract(c.body,'$.agentpack_id')=?1 AND p.value=r.digest)
        ORDER BY r.digest";
    bound_rows(db, DB_PREPARE, sql, &[&text_param(id)], 1, |row| {
        heads.push(db_string(row)?);
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    Ok(heads)
}

pub(crate) fn print_status(
    home: &Path,
    workspace: &Path,
    action: &str,
    quiet: bool,
) -> Result<(), String> {
    let workspace = checkout::canonical(workspace).map_err(|err| err.to_string())?;
    let lib = libraries::load_pinned("db")?;
    let mut db = crate::state::bootstrap::open(home, &lib)?;
    let node = mesh::node_id(&mut db).map_err(|err| err.1)?;
    let (key, pack) = if action.is_empty() {
        let key = promote::resolve(&mut db, home, &workspace, &node, None).map_err(|err| err.1)?;
        let pack = status(&mut db, home, &key, &workspace).map_err(|err| err.1)?;
        (key, pack)
    } else {
        let key = checkout::key(&workspace, &node).unwrap_or_default();
        let pack = moves::apply(&mut db, home, &workspace, &node, &key, action, "")
            .map_err(|err| err.1)?;
        (key, pack)
    };
    if !quiet {
        println!(
            "Key: {key}\nLocation: {} ({})\nDefinition root: {}\nCheckouts:",
            pack.location,
            pack.state,
            pack.definition_root
                .as_deref()
                .map_or_else(String::new, |path| path.display().to_string())
        );
        for path in checkouts(&mut db, &workspace, &node, &key).map_err(|err| err.1)? {
            println!("  {}", path.display());
        }
    }
    Ok(())
}

pub(super) fn checkouts(
    db: &mut Handle,
    workspace: &Path,
    node: &str,
    key: &str,
) -> Result<Vec<PathBuf>, Failure> {
    if key.is_empty() {
        return Ok(vec![workspace.to_owned()]);
    }
    let mut recent = Vec::from([workspace.to_owned()]);
    let sql = b"SELECT directory FROM (SELECT directory,last_used,id,row_number() OVER (PARTITION BY directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank FROM sessions WHERE node_id=? AND hidden=0 AND transport<>'shell' AND directory<>'' AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0) WHERE rank=1 ORDER BY last_used DESC,id DESC LIMIT 100";
    bound_rows(db, DB_PREPARE, sql, &[&text_param(node)], 1, |row| {
        recent.push(PathBuf::from(db_string(row)?));
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    let mut probed = BTreeSet::new();
    for folder in &recent {
        if !probed.insert(folder) {
            continue;
        }
        if folder != workspace
            && (protected::background_read_blocked(folder)
                || checkout::key(folder, node).as_deref() != Some(key))
        {
            continue;
        }
        let root = checkout::definition(folder).0.unwrap_or(folder);
        if !seen.insert(root.to_owned()) {
            continue;
        }
        result.push(root.to_owned());
        if let Some(listing) = checkout::git(root, &["worktree", "list", "--porcelain", "-z"]) {
            for entry in checkout::worktrees(&listing) {
                if entry.path.is_absolute()
                    && !protected::background_read_blocked(entry.path)
                    && seen.insert(entry.path.to_owned())
                {
                    result.push(entry.path.to_owned());
                }
            }
        }
    }
    Ok(result)
}

/// The first implicit install owns a fresh definition until its revision and binding are published.
pub(crate) struct InitialInstall<'a> {
    root: PathBuf,
    workspace: PathBuf,
    key: String,
    node: String,
    home: &'a Path,
    db: Handle,
    _locks: (std::fs::File, std::fs::File),
    published: bool,
}

impl<'a> InitialInstall<'a> {
    pub(crate) fn begin(home: &'a Path, workspace: &Path) -> Result<Option<Self>, String> {
        let (Some(checkout), None) = checkout::definition(workspace) else {
            return Ok(None);
        };
        let lib = libraries::load_pinned("db")?;
        let mut db = crate::state::bootstrap::open(home, &lib)?;
        let node = mesh::node_id(&mut db).map_err(|err| err.1)?;
        let key = checkout::key(workspace, &node).ok_or("cannot identify project")?;
        let root = checkout::folded_root(home, &key);
        let locks = (
            checkout::mutation_lock(home, &root).map_err(|err| err.to_string())?,
            checkout::mutation_lock(home, checkout).map_err(|err| err.to_string())?,
        );
        if checkout::definition(workspace).1.is_some() {
            return Err("the project pack changed; retry the install".into());
        }
        if scalar(
            &mut db,
            b"SELECT location FROM project_packs WHERE key=?",
            &[&text_param(&key)],
        )
        .map_err(|err| err.1)?
        .is_some()
        {
            return Err(
                "this project already has a pack; select its definition before installing".into(),
            );
        }
        private_dir(&root)?;
        if ["agentpack.toml", "pack.lock", ".project-pack"]
            .iter()
            .any(|name| {
                !root
                    .join(name)
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            })
        {
            return Err(
                "the folded definition contains files without a recorded project pack".into(),
            );
        }
        Ok(Some(Self {
            root,
            workspace: checkout.to_owned(),
            key,
            node,
            home,
            db,
            _locks: locks,
            published: false,
        }))
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn publish(mut self) -> Result<(), String> {
        use super::library::capture::{capture, Input};

        let input = Input {
            directory: self.workspace.to_string_lossy().into_owned(),
            agentpack_id: keyed_id(&self.key),
            name: self
                .workspace
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            ..Default::default()
        };
        capture(
            &mut self.db,
            &self.root,
            &self.node,
            &input,
            Some(&self.key),
        )
        .map_err(|err| err.1)?;
        self.published = true;
        bind_project(
            &mut self.db,
            self.home,
            &self.root,
            &self.workspace,
            &self.node,
            &self.key,
        )
        .map_err(|err| err.1.into())
    }
}

impl Drop for InitialInstall<'_> {
    fn drop(&mut self) {
        if !self.published {
            for name in ["agentpack.toml", "pack.lock", ".project-pack"] {
                let _ = std::fs::remove_file(self.root.join(name));
            }
        }
    }
}

pub(super) fn private_dir(root: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(root).map_err(|err| err.to_string())?;
    #[cfg(unix)]
    crate::state::bootstrap::ensure_private_home(root)?;
    #[cfg(windows)]
    crate::platform::private_directory(root)?;
    Ok(())
}

pub(super) fn keyed_id(key: &str) -> String {
    snapshot::sha256(format!("agentpack-library-key-v1\0{key}").as_bytes())[..32].into()
}

pub(super) fn bind_project(
    db: &mut Handle,
    home: &Path,
    root: &Path,
    workspace: &Path,
    node: &str,
    key: &str,
) -> Result<(), Failure> {
    for checkout in checkouts(db, workspace, node, key)? {
        bind(home, root, &checkout)
            .map_err(|_| (422, "Cannot bind the checkout to the project pack"))?;
    }
    Ok(())
}

pub(super) fn bind(home: &Path, root: &Path, workspace: &Path) -> Result<(), String> {
    let directory = checkout::state_dir(home, workspace);
    let path = directory.join("environment.toml");
    let folder_id = folder_identity(workspace).ok_or("cannot verify checkout binding")?;
    if let Some(data) = packages::read_optional(&path).map_err(|err| err.1)? {
        let binding: toml_edit::DocumentMut = std::str::from_utf8(&data)
            .map_err(|e| e.to_string())?
            .parse()
            .map_err(|e: toml_edit::TomlError| e.to_string())?;
        let definition = binding
            .get("definition_root")
            .and_then(toml_edit::Item::as_str)
            .unwrap_or_default();
        let id = binding
            .get("folder_id")
            .and_then(toml_edit::Item::as_str)
            .unwrap_or_default();
        if !definition.is_empty()
            && (id.is_empty() || !Path::new(definition).starts_with(home.join("environments")))
        {
            return Ok(());
        }
        if Path::new(definition) == root && id == folder_id {
            return Ok(());
        }
    }
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let mut document = toml_edit::DocumentMut::new();
    document["environment"] = toml_edit::value(
        root.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    );
    document["definition_root"] = toml_edit::value(root.to_string_lossy().into_owned());
    document["workspace_root"] = toml_edit::value(workspace.to_string_lossy().into_owned());
    document["folder_id"] = toml_edit::value(folder_id);
    lifecycle::publish_private(&path, document.to_string().as_bytes())
}

pub(crate) fn discover_folded(
    home: &Path,
    checkout_root: &Path,
) -> Result<Option<PathBuf>, String> {
    let Some(origin) = checkout::origin(checkout_root) else {
        return Ok(None);
    };
    let root = checkout::folded_root(home, &origin);
    if !root
        .join("agentpack.toml")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file())
    {
        return Ok(None);
    }
    if moves::clean_mirror(&root).map_err(|err| err.1)?.is_none() {
        return Ok(None);
    }
    bind(home, &root, checkout_root)?;
    Ok(Some(root))
}

/// Whether a definition is the workspace's own: in it or above it, in another worktree of its repository, or its project pack.
pub(crate) fn is_own(home: &Path, definition: &Path, workspace: &Path) -> bool {
    workspace.starts_with(definition)
        || is_folded(home, definition)
        || checkout::common_dir(definition)
            .is_some_and(|common| checkout::common_dir(workspace) == Some(common))
}

/// A project pack kept outside its checkout.
fn is_folded(home: &Path, definition: &Path) -> bool {
    definition.parent() == Some(home.join("environments").as_path())
        && definition
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("pack-"))
}

pub(crate) fn path_base<'a>(home: &Path, definition: &'a Path, workspace: &'a Path) -> &'a Path {
    if is_folded(home, definition) {
        return checkout::definition(workspace).0.unwrap_or(workspace);
    }
    definition
}

#[cfg(test)]
#[test]
fn only_a_definition_outside_the_repository_is_not_its_own() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let (home, main, other) = (root.join("home"), root.join("main"), root.join("other"));
    for path in [&main.join("nested"), &other] {
        std::fs::create_dir_all(path).unwrap();
    }
    let git = |directory: &Path, args: &[&str]| assert!(checkout::git(directory, args).is_some(), "{args:?}");
    git(&main, &["init", "-q"]);
    git(&main, &["-c", "user.name=t", "-c", "user.email=t@example.test", "commit", "-q", "--allow-empty", "-m", "first"]);
    git(&main, &["worktree", "add", "-q", "../linked"]);
    git(&other, &["init", "-q"]);
    assert!(is_own(&home, &main, &main.join("nested")));
    assert!(is_own(&home, &main, &root.join("linked")));
    assert!(is_own(&home, &home.join("environments/pack-fixture"), &main));
    assert!(!is_own(&home, &home.join("environments/team"), &main));
    assert!(!is_own(&home, &other, &main));
}

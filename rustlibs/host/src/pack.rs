//! Folded project packs and their local checkout bindings.
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

pub mod checkout;
mod command;
pub mod journal;
mod moves;
mod secrets;
mod snapshot;

use journal::{CHANGED, NAMES};
pub use moves::{git_remove, index_snapshot, recover};
pub use snapshot::{sha256, Snapshot};

pub type Failure = (u16, &'static str);
const UNAVAILABLE: Failure = (500, "Cannot read or write the project pack");
const LOCAL_STAMP: &str = "local-v1";

pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, Failure> {
    match checkout::metadata(path, 8 << 20) {
        Ok(data) => Ok(Some(data)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(UNAVAILABLE),
    }
}

pub fn bind(home: &Path, root: &Path, workspace: &Path) -> Result<(), String> {
    let directory = checkout::state_dir(home, workspace);
    let path = directory.join("environment.toml");
    let folder_id = checkout::folder_identity(workspace).ok_or("cannot verify checkout binding")?;
    if let Some(data) = read_optional(&path).map_err(|err| err.1)? {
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
    private_dir(&directory)?;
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
    journal::publish(&path, document.to_string().as_bytes(), 0o600).map_err(|err| err.1.into())
}

pub fn private_dir(root: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(root).map_err(|err| err.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = root.symlink_metadata().map_err(|error| error.to_string())?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o022 != 0 {
            return Err(format!(
                "project pack requires a private directory: {}",
                root.display()
            ));
        }
        if metadata.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(root, fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("protect {}: {error}", root.display()))?;
        }
    }
    #[cfg(windows)]
    crate::platform::private_directory(root)?;
    Ok(())
}

pub fn keyed_id(key: &str) -> String {
    sha256(format!("agentpack-library-key-v1\0{key}").as_bytes())[..32].into()
}

/// Whether a definition is the workspace's own: in it or above it, in another worktree of its repository, or its project pack.
pub fn is_own(home: &Path, definition: &Path, workspace: &Path) -> bool {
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

pub fn path_base<'a>(home: &Path, definition: &'a Path, workspace: &'a Path) -> &'a Path {
    if is_folded(home, definition) {
        return checkout::definition(workspace).0.unwrap_or(workspace);
    }
    definition
}

pub fn write_mirror(
    root: &Path,
    manifest: &[u8],
    lock: &[u8],
    revision: &str,
) -> Result<(), Failure> {
    journal::publish(&root.join(NAMES[0]), manifest, 0o600)?;
    journal::publish(&root.join(NAMES[1]), lock, 0o600)?;
    stamp(root, revision)
}

pub fn clean_mirror(root: &Path) -> Result<Option<String>, Failure> {
    let (parent, clean) = materialized(root)?;
    if !clean {
        return Err(CHANGED);
    }
    Ok(parent)
}

pub fn materialized(root: &Path) -> Result<(Option<String>, bool), Failure> {
    let data = read_optional(&root.join(".project-pack"))?;
    let snapshot = Snapshot::read(root)?;
    let Some(data) = data else {
        return Ok((None, snapshot.manifest.is_none() && snapshot.lock.is_none()));
    };
    let value = std::str::from_utf8(&data).map_err(|_| CHANGED)?;
    let (revision, digest) = value.trim().split_once(' ').ok_or(CHANGED)?;
    if revision.is_empty() || digest.is_empty() {
        return Err(CHANGED);
    }
    Ok((
        Some(revision.into()),
        snapshot.digest(root, revision) == digest,
    ))
}

pub fn stamp(root: &Path, revision: &str) -> Result<(), Failure> {
    let digest = Snapshot::read(root)?.digest(root, revision);
    journal::publish(
        &root.join(".project-pack"),
        format!("{revision} {digest}\n").as_bytes(),
        0o600,
    )
}

/// The first implicit install owns a fresh local definition until it publishes a checkout binding.
pub struct InitialInstall {
    root: PathBuf,
    workspace: PathBuf,
    home: PathBuf,
    _locks: (fs::File, fs::File),
    published: bool,
}

impl InitialInstall {
    pub fn begin(home: &Path, workspace: &Path) -> Result<Option<Self>, String> {
        let (Some(workspace), None) = checkout::definition(workspace) else {
            return Ok(None);
        };
        let workspace = checkout::canonical(workspace).map_err(|error| error.to_string())?;
        let (_, root) = folded_location(home, &workspace)?;
        let locks = (
            checkout::mutation_lock(home, &root).map_err(|error| error.to_string())?,
            checkout::mutation_lock(home, &workspace).map_err(|error| error.to_string())?,
        );
        if checkout::definition(&workspace).1.is_some() || !empty_mirror(&root)? {
            return Err("the project pack changed; retry the install".into());
        }
        private_dir(&root)?;
        Ok(Some(Self {
            root,
            workspace,
            home: home.to_owned(),
            _locks: locks,
            published: false,
        }))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn publish(mut self) -> Result<(), String> {
        complete_snapshot(&self.root)?;
        stamp(&self.root, LOCAL_STAMP).map_err(|err| err.1)?;
        self.published = true;
        bind(&self.home, &self.root, &self.workspace)
    }
}

impl Drop for InitialInstall {
    fn drop(&mut self) {
        if !self.published {
            for name in [NAMES[0], NAMES[1], ".project-pack"] {
                let _ = fs::remove_file(self.root.join(name));
            }
        }
    }
}

fn empty_mirror(root: &Path) -> Result<bool, String> {
    for name in [NAMES[0], NAMES[1], ".project-pack"] {
        match root.join(name).symlink_metadata() {
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(true)
}

fn complete_snapshot(root: &Path) -> Result<[Vec<u8>; 2], String> {
    let Snapshot { manifest, lock } = Snapshot::read(root).map_err(|err| err.1)?;
    match (manifest, lock) {
        (Some(manifest), Some(lock)) => Ok([manifest, lock]),
        _ => Err("The project pack requires both agentpack.toml and pack.lock".into()),
    }
}

fn folded_location(home: &Path, directory: &Path) -> Result<(String, PathBuf), String> {
    let raw_origin = checkout::raw_origin(directory);
    let local_key = || {
        let marker = directory.join(".git");
        let common = if marker.is_dir() && !marker.join("commondir").exists() {
            checkout::canonical(&marker).ok()
        } else {
            checkout::common_dir(directory)
        }
        .ok_or("Needs a Git repository")?;
        Ok::<_, String>(format!("local:{}", common.display()))
    };
    let key = match &raw_origin {
        Some(origin) => checkout::canonical_origin(home, origin.clone()),
        None => local_key()?,
    };
    let bound = crate::cli::definition::environment::bound(home, directory)?;
    if let Some(root) = bound.filter(|root| is_folded(home, root)) {
        if !empty_mirror(&root)? {
            return Ok((key, root));
        }
    }
    let root = checkout::folded_root(home, &key);
    if empty_mirror(&root)? {
        if let Some(origin) = raw_origin {
            for previous in [origin, local_key()?] {
                let previous = checkout::folded_root(home, &previous);
                if previous != root && !empty_mirror(&previous)? {
                    return Ok((key, previous));
                }
            }
        }
    }
    Ok((key, root))
}

pub fn discover_folded(home: &Path, checkout_root: &Path) -> Result<Option<PathBuf>, String> {
    if !home.join("environments").is_dir() || !checkout_root.join(".git").exists() {
        return Ok(None);
    }
    let (_, root) = folded_location(home, checkout_root)?;
    let (parent, clean) = materialized(&root).map_err(|err| err.1)?;
    if parent.is_none() || (!clean && parent.as_deref() != Some(LOCAL_STAMP)) {
        return Ok(None);
    }
    let snapshot = Snapshot::read(&root).map_err(|err| err.1)?;
    if snapshot.manifest.is_none() || snapshot.lock.is_none() {
        return Ok(None);
    }
    bind(home, &root, checkout_root)?;
    Ok(Some(root))
}

pub fn print_status(
    home: &Path,
    workspace: &Path,
    action: &str,
    quiet: bool,
) -> Result<(), String> {
    let workspace = checkout::canonical(workspace).map_err(|err| err.to_string())?;
    let (checkout, mut repository) = checkout::definition(&workspace);
    let (key, root) = if let Some(checkout) = checkout {
        let (key, root) = folded_location(home, checkout)?;
        if !action.is_empty() {
            if repository.is_some_and(|repository| repository != checkout) {
                return Err("The pack must be at the checkout root".into());
            }
            moves::apply(home, checkout, &root, &key, action)?;
            repository = checkout::definition(checkout).1;
        }
        (key, Some(root))
    } else if action.is_empty() {
        (String::new(), None)
    } else {
        return Err("Needs a Git repository".into());
    };
    if !quiet {
        let root = if let Some(root) = root.as_deref() {
            (!empty_mirror(root)?).then_some(root)
        } else {
            None
        };
        let (location, definition) = match (repository, root) {
            (Some(repo), _) => ("repo (ejected)", Some(repo)),
            (None, Some(root)) => ("agentpack (folded)", Some(root)),
            _ => ("none (none)", None),
        };
        println!(
            "Key: {key}\nLocation: {location}\nDefinition root: {}\nCheckouts:",
            definition.map_or_else(String::new, |path| path.display().to_string())
        );
        let checkout = checkout.unwrap_or(&workspace);
        for path in checkouts(checkout) {
            println!("  {}", path.display());
        }
    }
    Ok(())
}

fn checkouts(workspace: &Path) -> Vec<PathBuf> {
    let mut paths = vec![workspace.to_owned()];
    let mut seen = BTreeSet::from([workspace]);
    if let Some(listing) = checkout::git(workspace, &["worktree", "list", "--porcelain", "-z"]) {
        for entry in checkout::worktrees(&listing) {
            if entry.path.is_absolute() && seen.insert(entry.path) {
                paths.push(entry.path.to_owned());
            }
        }
    }
    paths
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
    let git = |directory: &Path, args: &[&str]| {
        assert!(checkout::git(directory, args).is_some(), "{args:?}")
    };
    git(&main, &["init", "-q"]);
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.test",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    );
    git(&main, &["worktree", "add", "-q", "../linked"]);
    git(&other, &["init", "-q"]);
    assert!(is_own(&home, &main, &main.join("nested")));
    assert!(is_own(&home, &main, &root.join("linked")));
    assert!(is_own(
        &home,
        &home.join("environments/pack-fixture"),
        &main
    ));
    assert!(!is_own(&home, &home.join("environments/team"), &main));
    assert!(!is_own(&home, &other, &main));
}

#[cfg(test)]
mod tests;

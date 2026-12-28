pub mod document;
mod eject;
pub mod environment;
mod extra;
pub mod github;
pub mod global;
pub mod lock;
pub mod mcp;
pub mod mode;
pub mod package;
pub(crate) mod preflight;
mod receipts;
mod saved_cache;

use super::{parse::Invocation, Failure};
use crate::libraries::{self, Handle};
use ap_abi::{ERR_OK, ERR_UNSUPPORTED, OP_PM_DECODE_PROJECT_MANIFEST};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub fn mode_component(mode: &str) -> String {
    if mode == "default" {
        return mode.into();
    }
    let name = environment::slug(mode);
    format!("{}-{}", if name.is_empty() { "mode" } else { &name }, &hex(&Sha256::digest(mode))[..8])
}

const MANIFEST: &str = "agentpack.toml";
const LOCK: &str = "pack.lock";

pub(super) fn owns(path: &str) -> bool {
    matches!(
        path,
        "init"
            | "lock"
            | "add"
            | "remove"
            | "update"
            | "list"
            | "sync"
            | "preflight"
            | "probe"
            | "pack"
            | "pack fold"
            | "pack eject"
            | "eject"
            | "mcp add"
            | "mcp remove"
            | "mcp list"
            | "extra sync-claude"
            | "config compare"
            | "support export"
    ) || super::ancestor("mode", path)
        || super::ancestor("env", path)
}

pub(super) fn run(inv: &Invocation) -> Result<(), Failure> {
    if inv.command.path == "init" {
        return init(inv);
    }
    if matches!(inv.command.path, "pack" | "pack fold" | "pack eject") {
        no_args(&inv.args()?, 2)?;
        let action = inv.command.path.strip_prefix("pack ").unwrap_or_default();
        crate::pack::print_status(
            &home()?,
            &selected_workspace(inv)?,
            action,
            inv.global("quiet") == "true",
        )?;
        return Ok(());
    }
    // `--global` needs no project, so it must not resolve one.
    if matches!(inv.command.path, "add" | "remove" | "update" | "mcp add" | "mcp remove")
        && (inv.flag("global") == "true" || inv.changed("owner"))
    {
        return global::run(inv);
    }
    let mut roots = Roots::resolve(inv)?;
    let action = inv.command.path;
    let args = inv.args()?;
    if action == "eject" {
        return eject::run(inv, &args, &roots);
    }
    if matches!(action, "preflight" | "probe") {
        return preflight::run(inv, &args, &roots);
    }
    if matches!(action, "config compare" | "support export") {
        return receipts::run(inv, &args, &roots.workspace);
    }
    if super::ancestor("env", action) {
        return environment::run(inv, &args, roots);
    }
    if action == "extra sync-claude" {
        return extra::run(inv, &args, &roots.workspace);
    }
    let mutates = matches!(
        action,
        "lock" | "update" | "add" | "remove" | "mcp add" | "mcp remove"
    ) || super::ancestor("mode", action)
        && !matches!(action, "mode show" | "mode list");
    let home = home()?;
    let first_install = if action == "add"
        && args.len() == 1
        && inv.global("definition-root").is_empty()
        && inv.global("env").is_empty()
        && roots.definition == roots.workspace
    {
        crate::pack::InitialInstall::begin(&home, &roots.workspace)?
    } else {
        None
    };
    if let Some(install) = &first_install {
        roots.definition = install.root().to_owned();
    }
    let _guard = (mutates && first_install.is_none())
        .then(|| mutation(&home, &roots.definition))
        .transpose()?;
    match action {
        "add" | "remove" if args.len() != 1 => {
            return Err(Failure::command(
                2,
                format!("{action} requires exactly one package spec"),
            ));
        }
        "list" | "lock" | "sync" => no_args(&args, 2)?,
        _ => {}
    }
    let mut pm = libraries::load_pinned("pm")?.allocate()?;
    let root = &roots.definition;
    let manifest = read(&root.join(MANIFEST))?;
    let project = manifest
        .as_deref()
        .map(|text| decode_manifest(&mut pm, text, base(root)))
        .transpose()?;
    let lock = match lock::load(&mut pm, root) {
        Ok(lock) => lock,
        Err(error) if action == "lock" && !error.hash => {
            eprintln!(
                "warning: {}; regenerating {}",
                error.message,
                root.join(LOCK).display()
            );
            None
        }
        Err(error) => return Err(error.command_message().into()),
    };
    let quiet = inv.global("quiet") == "true";
    let progress = !quiet && inv.global("no-progress") != "true";
    match action {
        "list" => package::list(root, lock.as_ref(), project.as_ref(), quiet),
        "sync" => package::sync(inv, &mut pm, &home, roots, project, lock),
        "lock" | "update" | "add" | "remove" => package::run(
            inv, &args, &mut pm, &home, &roots, manifest, project, lock, progress,
        ).map(drop),
        "mcp add" | "mcp remove" | "mcp list" => {
            mcp::run(inv, &args, &home, root, &mut pm, manifest, project, lock)
        }
        _ => mode::run(inv, &args, &roots, &home, manifest, project, lock.as_ref()),
    }?;
    if let Some(install) = first_install {
        install.publish()?;
    }
    Ok(())
}

/// Applies one change under the caller’s definition lock and returns the resulting pins.
pub fn edit_dependency(
    home: &Path,
    workspace: &Path,
    definition: &Path,
    action: &str,
    spec: &str,
) -> Result<lock::Lock, (u16, &'static str)> {
    const FAILED: (u16, &str) = (500, "gateway operation failed");
    let command = super::catalog::COMMANDS
        .iter()
        .find(|c| c.path == action)
        .ok_or(FAILED)?;
    let arguments = ["--quiet".into(), action.into(), "--".into(), spec.into()];
    let inv = super::parse::parse(command, &arguments).map_err(|_| FAILED)?;
    let roots = Roots {
        definition: definition.to_owned(),
        workspace: workspace.to_owned(),
    };
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| FAILED)?;
    let manifest = read(&definition.join(MANIFEST)).map_err(|_| FAILED)?;
    let project = manifest
        .as_deref()
        .map(|text| decode_manifest(&mut pm, text, base(definition)))
        .transpose()
        .map_err(|_| FAILED)?;
    if action == "remove"
        && !project
            .as_ref()
            .is_some_and(|p| document::table(&p["dependencies"]).any(|(key,_)| key.eq_ignore_ascii_case(spec)))
    {
        return Err((400, "package is not a direct dependency of this project"));
    }
    let previous = lock::load(&mut pm, definition).map_err(|_| FAILED)?;
    package::run(
        &inv,
        &[spec],
        &mut pm,
        home,
        &roots,
        manifest,
        project,
        previous,
        false,
    )
    .map_err(|error| {
        crate::state::obs::command_failure(&["gateway".into()]);
        if action == "remove" {
            FAILED
        } else if error.message.contains(" is not a package: ") {
            (400, "There is no skill or plugin at that address. Use the link to the folder that holds it.")
        } else {
            (502, "Couldn't fetch that package. Check the source and this machine's GitHub access.")
        }
    })
}

/// Build an artifact move's pinned definition without resolving any unrelated dependency.
#[cfg(unix)]
pub fn artifact_definition(
    pm: &mut Handle,
    home: &Path,
    workspace: &Path,
    original: [Option<&[u8]>; 2],
    spec: &str,
    returning: bool,
) -> Result<[Vec<u8>; 2], String> {
    let (module, commit) = spec.split_once('@').ok_or("invalid artifact package pin")?;
    let pin = package::library_pin(pm, home, spec, false)?;
    let text = original[0]
        .map(std::str::from_utf8)
        .transpose().map_err(|_| "invalid project manifest")?
        .map_or_else(|| stub(base(workspace), "0.0.1"), str::to_owned);
    let mut lock = match original[1] {
        Some(bytes) => lock::load_text(pm, &workspace.join(LOCK), std::str::from_utf8(bytes).map_err(|_| "invalid project lockfile")?)
            .map_err(|error| error.message)?,
        None => lock::empty(base(workspace), "0.0.1"),
    };
    let parsed = document::decode_toml(&text)?;
    let dependency = parsed["dependencies"].get(module);
    let manifest = if returning {
        if !dependency.is_some_and(|entry| entry["commit"] == commit) || !lock.packages.contains(&pin) {
            return Err("the active Library package pin changed".into());
        }
        lock.packages.retain(|entry| entry.module != module);
        document::remove(&text, &["dependencies", module])?.ok_or("the Library package is missing")?
    } else {
        if dependency.is_some() || lock.packages.iter().any(|entry| entry.module == module) {
            return Err("the Library package is already installed".into());
        }
        lock.packages.push(pin);
        document::set(&text, &["dependencies"], module, &format!("{{ commit = {} }}", quoted(commit)), false)?
    };
    Ok([manifest.into_bytes(), lock.encode().into_bytes()])
}

/// Checks the pinned trees before a Library restore changes the working definition.
fn missing<'a>(home: &Path, lock: &'a lock::Lock) -> impl Iterator<Item = &'a lock::Package> {
    let cache = home.join("cache");
    lock.packages.iter().filter(move |pin| package::valid_cache_key(&pin.cache_key) && cache.join(&pin.cache_key).symlink_metadata().is_err())
}

/// Download the pinned packages this machine has never cached. Every pin stays as recorded.
pub fn fetch_missing(pm: &mut Handle, home: &Path, lock: &lock::Lock) -> Result<(), String> {
    let mut client = github::Client::with_timeout(home, std::time::Duration::from_secs(60));
    for pin in missing(home, lock) {
        ensure_home(home)?;
        if pin.module.starts_with("library/") {
            package::library_pin(pm, home, &format!("{}@{}", pin.module, pin.commit), false)?;
        } else if !pin.commit.is_empty() {
            client.package(pm, github::Source::from_spec(&pin.module)?, &pin.commit, Some(pin), github::Refresh::Cached, false).map_err(String::from)?;
        }
    }
    Ok(())
}

pub fn verify_restore(
    home: &Path,
    root: &Path,
    manifest: &str,
    lock: &str,
) -> Result<(), (u16, &'static str)> {
    const INVALID: (u16, &str) = (400, "invalid agentpack revision snapshot");
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| (503, "package manager unavailable"))?;
    decode_manifest(&mut pm, manifest, base(root)).map_err(|_| INVALID)?;
    let lock = lock::load_text(&mut pm, &root.join(LOCK), lock).map_err(|_| INVALID)?;
    for pin in &lock.packages {
        if !package::valid_cache_key(&pin.cache_key)
            || !home
                .join("cache")
                .join(&pin.cache_key)
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
        {
            return Err((400, "a pinned package is unavailable in the local cache"));
        }
        if !package::cache_mismatch(&mut pm, home, pin).is_ok_and(|mismatch| mismatch.is_none()) {
            return Err((400, "a pinned package failed content verification"));
        }
    }
    Ok(())
}

// The frozen launcher holds the same project mutation lock as this CLI.
#[cfg(any(unix, windows))]
pub(crate) fn resolve_staging_dependencies(
    pm: &mut Handle,
    home: &Path,
    project: &Path,
    workspace: &Path,
    manifest: &[u8],
    refresh: bool,
    repair: bool,
    client: &mut github::Client<'_>,
) -> Result<(), String> {
    let text = std::str::from_utf8(manifest).map_err(|_| "agentpack.toml must be UTF-8")?;
    let definition = decode_manifest(pm, text, base(project))?;
    let current = lock::load(pm, project).map_err(|error| error.message)?;
    let exists = current.is_some();
    let mut previous = current
        .unwrap_or_else(|| {
            lock::empty(
                definition["name"].as_str().unwrap_or(base(project)),
                definition["version"].as_str().unwrap_or("0.0.1"),
            )
        });
    ensure_home(home)?;
    let next = package::resolve(
        pm,
        home,
        crate::pack::path_base(home, project, workspace),
        &definition,
        &previous,
        false,
        if refresh { github::Refresh::PreferFresh } else { github::Refresh::Cached },
        repair,
        false,
        &[],
        client,
    )?;
    if read(&project.join(MANIFEST))?.as_deref() != Some(text) {
        return Err("project definition changed during dependency resolution".into());
    }
    if refresh || !exists || next != previous.packages {
        let changes = exists.then(|| package::lock_changes(&previous.packages, &next, !refresh));
        previous.packages = next;
        previous.save(project)?;
        for change in changes.into_iter().flatten() {
            eprintln!("warning: pack.lock: {change}");
        }
    }
    Ok(())
}

pub(super) fn no_args(args: &[&str], code: u8) -> Result<(), Failure> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(Failure::command(
            code,
            format!("unexpected arguments: {}", args.join(" ")),
        ))
    }
}

pub(super) struct Roots {
    pub(super) definition: PathBuf,
    pub(super) workspace: PathBuf,
}

impl Roots {
    pub(super) fn resolve(inv: &Invocation) -> Result<Self, Failure> {
        let explicit = inv.global("definition-root");
        let env = if inv.command.path == "mcp add" {
            inv.values("env")
                .filter(|v| !v.contains('='))
                .last()
                .unwrap_or(inv.global("env"))
        } else {
            inv.global("env")
        };
        let environment = if env.is_empty() {
            None
        } else {
            if !explicit.is_empty() {
                return Err("use either --env or --definition-root, not both".into());
            }
            Some(environment::resolve_ref(env)?)
        };
        let workspace = selected_workspace(inv)?;
        let allow_missing = matches!(
            inv.command.path,
            "add" | "mcp list" | "config compare" | "support export"
        ) || inv.command.raw || super::ancestor("env", inv.command.path);
        let mut require_definition = !allow_missing || !explicit.is_empty() || !env.is_empty();
        let definition = if let Some(environment) = environment {
            canonical(&environment)?
        } else if !explicit.is_empty() {
            canonical(Path::new(explicit))?
        } else {
            let (checkout, found) = checkout(&workspace);
            let project = inv.global("project-root");
            let home = home()?;
            if let Some(bound) = bound_definition(&home, &workspace, checkout, found.is_some())? {
                require_definition = true;
                canonical(&bound)?
            } else if checkout.is_some() && found.is_some() {
                found.unwrap()
            } else if !project.is_empty() {
                let root = canonical(Path::new(project));
                match root {
                    Ok(root) if !allow_missing || has_definition(&root) => root,
                    Err(error) if !allow_missing => return Err(error.into()),
                    _ => workspace.clone(),
                }
            } else {
                found.unwrap_or_else(|| workspace.clone())
            }
        };
        if require_definition && !has_definition(&definition) {
            return Err(format!(
                "no agentpack.toml or pack.lock found from {}",
                definition.display()
            )
            .into());
        }
        Ok(Self {
            definition,
            workspace,
        })
    }
}

/// The definition bound to a folder or its checkout, or the project pack kept outside the checkout.
fn bound_definition(
    home: &Path,
    workspace: &Path,
    checkout: Option<&Path>,
    found: bool,
) -> Result<Option<PathBuf>, String> {
    if checkout.is_some() && found {
        return Ok(None);
    }
    for location in std::iter::once(workspace).chain(checkout.filter(|path| *path != workspace)) {
        if let Some(bound) = environment::bound(home, location)? {
            return Ok(Some(bound));
        }
    }
    match checkout {
        Some(checkout) => crate::pack::discover_folded(home, checkout),
        None => Ok(None),
    }
}

/// The definition a chat started in a folder uses: the one the commands above resolve there.
pub fn launch_definition(home: &Path, folder: &Path) -> Result<PathBuf, String> {
    let folder = canonical(folder)?;
    let (checkout, found) = checkout(&folder);
    let bound = bound_definition(home, &folder, checkout, found.is_some())?;
    Ok(bound.or(found).unwrap_or(folder))
}

fn selected_workspace(inv: &Invocation) -> Result<PathBuf, Failure> {
    for flag in ["workspace", "project-root"] {
        let value = inv.global(flag);
        if !value.is_empty() {
            return Ok(canonical(Path::new(value))?);
        }
    }
    env::current_dir()
        .map_err(|error| format!("get current directory: {}", io_detail(&error)).into())
}

fn checkout(workspace: &Path) -> (Option<&Path>, Option<PathBuf>) {
    let mut found = None;
    for path in workspace.ancestors() {
        if found.is_none() && has_definition(path) {
            found = Some(path.to_owned());
        }
        if path.join(".git").symlink_metadata().is_ok() {
            return (Some(path), found);
        }
    }
    (None, found)
}

fn has_definition(path: &Path) -> bool {
    path.join(MANIFEST).is_file() || path.join(LOCK).is_file()
}

fn home() -> Result<PathBuf, String> {
    libraries::agentpack_home().ok_or_else(|| "cannot resolve Agentpack home".to_owned())
}

fn open_database(path: &Path, write: bool) -> Result<Handle, String> {
    use crate::state::{DB_EXEC, execute};

    const DB_OPEN: u32 = 1;
    let library = libraries::load_pinned("db")?;
    if !write {
        return crate::state::open_plain_read_only(&library, path);
    }
    let mut db = library.allocate()?;
    let mode = 2;
    execute(&mut db, DB_OPEN, &[path.as_os_str().as_encoded_bytes(), &[mode]])?;
    execute(&mut db, DB_EXEC, &[b"PRAGMA busy_timeout(5000);"])?;
    Ok(db)
}

fn ensure_home(home: &Path) -> Result<(), String> {
    for name in ["cache", "local", "projects", "environments"] {
        let path = home.join(name);
        #[cfg(windows)]
        if matches!(name, "cache" | "projects") {
            crate::platform::private_directory(&path)?;
            continue;
        }
        fs::create_dir_all(&path)
            .map_err(|error| format!("create {}: {}", path.display(), io_detail(&error)))?;
    }
    Ok(())
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    let absolute = std::path::absolute(path)
        .map_err(|error| format!("resolve {}: {}", path.display(), io_detail(&error)))?;
    let resolved = fs::canonicalize(&absolute).map_err(|error| {
        format!(
            "resolve {}: lstat {}: {}",
            path.display(),
            absolute.display(),
            io_detail(&error)
        )
    })?;
    #[cfg(windows)]
    let resolved = crate::platform::staging::without_verbatim(resolved);
    Ok(resolved)
}

fn io_detail(error: &io::Error) -> String {
    let message = error.to_string();
    message
        .split_once(" (os error ")
        .map_or(message.as_str(), |(text, _)| text)
        .to_lowercase()
}

fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::metadata(path) {
        Ok(info) if info.is_file() => fs::read_to_string(path)
            .map(Some)
            .map_err(|error| format!("read {}: {}", path.display(), io_detail(&error))),
        Ok(_) => Err(format!("{} is not a regular file", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("inspect {}: {}", path.display(), io_detail(&error))),
    }
}

pub(crate) fn base(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("project")
}

pub fn state_dir(home: &Path, root: &Path) -> PathBuf {
    home.join("projects")
        .join(hex(&Sha256::digest(root.as_os_str().as_encoded_bytes()))[..16].to_owned())
}

fn mutation(home: &Path, root: &Path) -> Result<File, String> {
    let directory = state_dir(home, root);
    fs::create_dir_all(&directory)
        .map_err(|error| format!("create {}: {}", directory.display(), io_detail(&error)))?;
    let path = directory.join("mutation.lock");
    if path.symlink_metadata().is_ok_and(|info| !info.is_file()) {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| format!("open project mutation lock: {}", io_detail(&error)))?;
    file.lock()
        .map_err(|error| format!("wait for project mutation: {}", io_detail(&error)))?;
    let pending = |path: &Path| {
        !path
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    if pending(&crate::pack::checkout::journal_path(home, root)) {
        return Err(
            "recover the interrupted project pack move before changing this definition".into(),
        );
    }
    if ["staging-default.publish", "staging-definition.publish"]
        .into_iter()
        .any(|name| pending(&directory.join(name)))
    {
        return Err(
            "recover interrupted staging publication before changing this definition".into(),
        );
    }
    Ok(file)
}

#[cfg(test)]
#[test]
fn definition_mutation_rejects_pending_pack_move() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("project");
    let journal = crate::pack::checkout::journal_path(home.path(), &root);
    fs::create_dir_all(journal.parent().unwrap()).unwrap();
    fs::write(&journal, "{}").unwrap();

    let error = mutation(home.path(), &root).unwrap_err();
    assert!(error.contains("interrupted project pack move"));
    fs::remove_file(journal).unwrap();
    assert!(mutation(home.path(), &root).is_ok());
}

fn atomic(path: &Path, contents: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("file has no parent directory")?;
    let write = || -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o644))?;
        }
        file.write_all(contents.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    };
    write().map_err(|error| format!("write {}: {}", path.display(), io_detail(&error)))
}

pub fn decode_manifest(
    pm: &mut Handle,
    text: &str,
    directory: &str,
) -> Result<Value, String> {
    let (status, [data]) = pm.invoke(
        OP_PM_DECODE_PROJECT_MANIFEST,
        &[text.as_bytes(), directory.as_bytes()],
        16 << 20,
    )?;
    if status == ERR_UNSUPPORTED {
        return document::decode_manifest(text, directory);
    }
    let value: Value =
        serde_json::from_slice(&data).map_err(|error| format!("decode agentpack.toml: {error}"))?;
    match status {
        ERR_OK => Ok(value),
        _ if value["error"] == "invalidModeBase" => Err(format!(
            "parse agentpack.toml: mode: invalid mode base {}: expected all or none",
            value["value"]
        )),
        _ => Err("could not decode agentpack.toml".into()),
    }
}

fn quoted(value: &str) -> String {
    serde_json::to_string(value).expect("serialize string")
}

fn stub(name: &str, version: &str) -> String {
    format!(
        "# Agentpack project manifest — direct dependencies only. Run \x60agentpack lock\x60 to refresh pack.lock.\n\nname = {}\nversion = {}\n\n[dependencies]\n# \"github.com/owner/repo/path\" = {{}}\n",
        quoted(name),
        quoted(version)
    )
}

pub fn write_empty_definition(root: &Path, name: &str) -> Result<(), String> {
    atomic(&root.join(MANIFEST), &stub(name, "0.0.1"))?;
    lock::empty(name, "0.0.1").save(root)
}

fn init(inv: &Invocation) -> Result<(), Failure> {
    let project = inv.global("project-root");
    let root = if project.is_empty() {
        let cwd = env::current_dir()
            .map_err(|error| format!("get current directory: {}", io_detail(&error)))?;
        cwd.ancestors()
            .find(|p| has_definition(p))
            .unwrap_or(&cwd)
            .to_owned()
    } else {
        std::path::absolute(project)
            .map_err(|error| format!("resolve {project}: {}", io_detail(&error)))?
    };
    no_args(&inv.args()?, 1)?;
    let home = home()?;
    let _guard = mutation(&home, &canonical(&root)?)?;
    let name = inv.flag("name");
    let name = if name.is_empty() { base(&root) } else { name };
    let version = inv.flag("version");
    let version = if version.is_empty() { "0.0.1" } else { version };
    let quiet = inv.global("quiet") == "true";
    if !quiet {
        println!("Initializing agentpack…");
    }
    let manifest = root.join(MANIFEST);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&manifest)
        .map_err(|error| {
            format!(
                "create manifest {}: open {}: {}",
                manifest.display(),
                manifest.display(),
                io_detail(&error)
            )
        })?;
    file.write_all(stub(name, version).as_bytes())
        .map_err(|error| {
            format!(
                "write manifest {}: {}",
                manifest.display(),
                io_detail(&error)
            )
        })?;
    let lock_path = root.join(LOCK);
    if lock_path.exists() {
        return Err(format!("pack.lock already exists: {}", lock_path.display()).into());
    }
    ensure_home(&home)?;
    lock::empty(name, version).save(&root)?;
    if !quiet {
        println!("Created {} and {}", manifest.display(), lock_path.display());
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut out, "{byte:02x}").unwrap();
    }
    out
}

#[cfg(all(test, unix))]
#[test]
fn a_chat_uses_the_project_pack_kept_outside_its_checkout() {
    use std::os::unix::fs::MetadataExt;
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let (home, checkout) = (root.join("home"), root.join("checkout"));
    let nested = checkout.join("nested");
    let pack = home.join("environments/pack-fixture");
    for path in [&checkout.join(".git"), &nested, &pack] {
        fs::create_dir_all(path).unwrap();
    }
    assert_eq!(launch_definition(&home, &checkout).unwrap(), checkout);
    fs::write(pack.join(MANIFEST), "").unwrap();
    let state = state_dir(&home, &checkout);
    fs::create_dir_all(&state).unwrap();
    let id = fs::metadata(&checkout).unwrap().ino();
    fs::write(
        state.join("environment.toml"),
        format!("definition_root = '{}'\nfolder_id = '{id:x}'\n", pack.display()),
    )
    .unwrap();
    assert_eq!(launch_definition(&home, &checkout).unwrap(), pack);
    assert_eq!(launch_definition(&home, &nested).unwrap(), pack);
    // A definition inside the checkout still wins.
    fs::write(checkout.join(MANIFEST), "").unwrap();
    assert_eq!(launch_definition(&home, &nested).unwrap(), checkout);
}

#[cfg(test)]
#[test]
fn only_pins_missing_from_the_cache_are_fetched() {
    let home = tempfile::tempdir().unwrap();
    let mut lock = lock::empty("fixture", "0.0.1");
    let keys = ["a".repeat(64), "b".repeat(64), "../escape".into()];
    lock.packages = keys.iter().map(|key| lock::Package { cache_key: key.clone(), ..Default::default() }).collect();
    fs::create_dir_all(home.path().join("cache").join(&keys[0])).unwrap();
    let left: Vec<_> = missing(home.path(), &lock).map(|pin| pin.cache_key.as_str()).collect();
    assert_eq!(left, [keys[1].as_str()]);
}

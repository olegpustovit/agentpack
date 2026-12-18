mod bundle;

use super::{
    atomic, base, decode_manifest, document, ensure_home, fs, has_definition, home, io, io_detail,
    libraries, lock, no_args, quoted, read, state_dir, Failure, Invocation, Path, PathBuf, Roots,
    LOCK, MANIFEST,
};
use std::io::Write;

const BINDING: &str = "environment.toml";

pub(super) struct Binding {
    pub(super) name: String,
    definition: PathBuf,
    folder_id: String,
}

pub(super) fn bound(home: &Path, workspace: &Path) -> Result<Option<PathBuf>, String> {
    Ok(binding(home, workspace)?
        .filter(|b| b.folder_id.is_empty() || folder_matches(workspace, &b.folder_id))
        .map(|b| b.definition))
}

#[cfg(target_os = "macos")]
pub(crate) fn project_requires_user_access(
    home: Option<&Path>,
    workspace: &Path,
    protected: impl Fn(&Path) -> bool,
) -> bool {
    if protected(workspace) || protected(&workspace.join(".agents/mcp.json")) {
        return true;
    }
    let protected_definition = |root: &Path| protected(&root.join(MANIFEST)) || protected(&root.join(LOCK));
    if let Some(home) = home {
        let binding_path = state_dir(home, workspace).join(BINDING);
        if protected(&binding_path) {
            return true;
        }
        if let Ok(Some(binding)) = binding(home, workspace) {
            return protected_definition(&binding.definition);
        }
    }
    for root in workspace.ancestors() {
        if protected_definition(root) {
            return true;
        }
        if has_definition(root) {
            break;
        }
    }
    false
}

#[cfg(unix)]
fn folder_matches(workspace: &Path, id: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(workspace).is_ok_and(|info| id == format!("{:x}", info.ino()))
}

#[cfg(windows)]
fn folder_matches(workspace: &Path, id: &str) -> bool {
    use std::{os::windows::fs::OpenOptionsExt, os::windows::io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_READ_ATTRIBUTES,
    };
    let Ok(file) = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(workspace)
    else {
        return false;
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let success = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0;
    success
        && id
            == format!(
                "{:x}:{:x}:{:x}",
                info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
            )
}

pub(super) fn binding(home: &Path, workspace: &Path) -> Result<Option<Binding>, String> {
    let path = state_dir(home, workspace).join(BINDING);
    match path.symlink_metadata() {
        Ok(info) if info.is_file() && info.len() <= 1 << 20 => {}
        Ok(_) => return Err("invalid metadata file".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read environment binding: {}", io_detail(&error))),
    }
    let Some(text) = read(&path)? else {
        return Ok(None);
    };
    let binding = toml_edit::Document::parse(&text)
        .map_err(|error| format!("parse environment binding: {}", error.message()))?;
    let get = |field: &str| {
        binding
            .as_table()
            .get(field)
            .and_then(toml_edit::Item::as_str)
            .unwrap_or_default()
            .trim()
    };
    let definition = get("definition_root");
    if definition.is_empty() {
        return Ok(None);
    }
    Ok(Some(Binding {
        name: get("environment").into(),
        definition: PathBuf::from(definition),
        folder_id: get("folder_id").into(),
    }))
}

pub(super) fn slug(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

fn directory(home: &Path, name: &str) -> Result<PathBuf, String> {
    let name = slug(name.trim());
    if name.is_empty() {
        return Err("environment name is required".into());
    }
    Ok(home.join("environments").join(name))
}

pub(super) fn resolve_ref(value: &str) -> Result<PathBuf, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("environment name or path is required".into());
    }
    let path = Path::new(value);
    if path.is_absolute() || value.starts_with('.') || value.contains(std::path::MAIN_SEPARATOR) {
        let path = absolute(path)?;
        if !has_definition(&path) {
            return Err(format!(
                "no agentpack.toml or pack.lock found from {}",
                path.display()
            ));
        }
        return Ok(path);
    }
    let path = directory(&home()?, value)?;
    if !has_definition(&path) {
        return Err(format!(
            "unknown environment {value:?} (expected {})",
            path.display()
        ));
    }
    Ok(path)
}

pub(super) fn run(inv: &Invocation, args: &[&str], roots: Roots) -> Result<(), Failure> {
    let home = home()?;
    let workspace = &roots.workspace;
    let quiet = inv.global("quiet") == "true";
    match inv.command.name() {
        "init" => init(inv, args, &home, quiet)?,
        "use" | "bind" => {
            if args.len() != 1 {
                return Err("env use requires an environment name or path".into());
            }
            let definition = resolve_ref(args[0])?;
            let workspace = if inv.flag("project").is_empty() {
                workspace.to_owned()
            } else {
                absolute(Path::new(inv.flag("project")))?
            };
            let key = super::canonical(&workspace)?;
            let state = state_dir(&home, &key);
            fs::create_dir_all(&state)
                .map_err(|error| format!("create {}: {}", state.display(), io_detail(&error)))?;
            let body = format!(
                "environment = {}\ndefinition_root = {}\nworkspace_root = {}\n",
                lock::literal(base(&definition)),
                lock::literal(&definition.to_string_lossy()),
                lock::literal(&workspace.to_string_lossy())
            );
            atomic(&state.join(BINDING), &body)?;
            if !quiet {
                println!(
                    "Bound workspace {} -> {}",
                    workspace.display(),
                    definition.display()
                );
            }
        }
        "unuse" => {
            no_args(args, 1)?;
            let path = state_dir(&home, workspace).join(BINDING);
            if let Err(error) = fs::remove_file(&path) {
                if error.kind() != io::ErrorKind::NotFound {
                    return Err(format!("remove {}: {}", path.display(), io_detail(&error)).into());
                }
            }
            if !quiet {
                println!("Cleared environment binding for {}", workspace.display());
            }
        }
        "list" => {
            no_args(args, 1)?;
            let root = home.join("environments");
            let mut names = match fs::read_dir(&root) {
                Ok(entries) => entries
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| io_detail(&error))?
                    .into_iter()
                    .filter(|entry| {
                        entry.file_type().is_ok_and(|ty| ty.is_dir())
                            && has_definition(&entry.path())
                    })
                    .map(|entry| entry.file_name())
                    .collect::<Vec<_>>(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => {
                    return Err(format!("read {}: {}", root.display(), io_detail(&error)).into())
                }
            };
            names.sort_unstable();
            if !quiet {
                if names.is_empty() {
                    println!("No environments under {}", root.display());
                } else {
                    println!("NAME\tPATH");
                    for name in names {
                        println!("{}\t{}", name.to_string_lossy(), root.join(&name).display());
                    }
                }
            }
        }
        "status" => {
            no_args(args, 1)?;
            let binding = binding(&home, workspace)?;
            if !quiet {
                println!(
                    "workspace\t{}\nagentpack_home\t{}",
                    workspace.display(),
                    home.display()
                );
                if let Some(binding) = binding {
                    println!(
                        "environment\t{}\ndefinition_root\t{}",
                        binding.name,
                        binding.definition.display()
                    );
                } else {
                    println!("binding\t(none)");
                }
            }
        }
        "export" => {
            let source = if inv.flag("from").is_empty() {
                roots.definition
            } else {
                resolve_ref(inv.flag("from"))?
            };
            if args.len() != 1 {
                return Err("env export requires a destination bundle path".into());
            }
            bundle::export(&source, Path::new(args[0]))?;
            if !quiet {
                println!("Exported {} -> {}", source.display(), args[0]);
                println!("Includes manifest, unchanged lock, optional contract and checksums; excludes cache, bindings, receipts, auth and history. Review definitions before sharing.");
            }
        }
        "import" => {
            if args.len() != 1 {
                return Err("env import requires a bundle path".into());
            }
            let mut name = inv.flag("name");
            if name.is_empty() {
                name = base(Path::new(args[0]));
                for ext in [".bundle", ".tar.gz", ".tgz"] {
                    name = name.strip_suffix(ext).unwrap_or(name);
                }
            }
            let dir = destination(&home, name, inv.flag("dir"))?;
            bundle::import(Path::new(args[0]), &dir)?;
            if !quiet {
                println!("Imported bundle into {}", dir.display());
            }
        }
        "restore" => {
            no_args(args, 1)?;
            let mode = match inv.global("mode") {
                "" => "default",
                mode => mode,
            };
            let mut pm = crate::libraries::load_pinned("pm")?.allocate()?;
            let options = crate::pm::frozen::SyncOptions {
                strict_external: roots.definition != *workspace,
                frozen: true,
                ..Default::default()
            };
            crate::pm::frozen::synchronize(&mut pm, &roots.definition, workspace, mode, options)?;
            if !quiet {
                println!("Restored locked cache + staging for {} (pack.lock unchanged)", roots.definition.display());
            }
        }
        _ => unreachable!("unknown environment command"),
    }
    Ok(())
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    let source = std::path::absolute(path)
        .map_err(|error| format!("resolve {}: {}", path.display(), io_detail(&error)))?;
    let mut out = PathBuf::new();
    for component in source.components() {
        if component == Component::ParentDir && out.parent().is_some() {
            out.pop();
        } else if component != Component::ParentDir {
            out.push(component.as_os_str());
        }
    }
    Ok(out)
}

fn destination(home: &Path, name: &str, dir: &str) -> Result<PathBuf, String> {
    if dir.is_empty() {
        directory(home, name)
    } else {
        absolute(Path::new(dir))
    }
}

fn init(inv: &Invocation, mut args: &[&str], home: &Path, quiet: bool) -> Result<(), Failure> {
    let mut name = inv.flag("name");
    if name.is_empty() && args.len() == 1 {
        name = args[0];
        args = &[];
    }
    no_args(args, 1)?;
    if name.is_empty() && inv.flag("dir").is_empty() {
        return Err("env init requires a name or --dir".into());
    }
    ensure_home(home)?;
    let dir = destination(home, name, inv.flag("dir"))?;
    let guard = publication_lock(&dir, ".init.lock")?;
    let existing = match dir.symlink_metadata() {
        Ok(info) if !info.is_dir() => {
            return Err(format!(
                "environment destination is not a directory: {}",
                dir.display()
            )
            .into())
        }
        Ok(_) => {
            if fs::read_dir(&dir)
                .map_err(|error| io_detail(&error))?
                .next()
                .is_some()
            {
                return Err(
                    format!("environment destination must be empty: {}", dir.display()).into(),
                );
            }
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(io_detail(&error).into()),
    };
    let tmp = tempfile::Builder::new()
        .prefix(".agentpack-init-")
        .tempdir_in(dir.parent().unwrap())
        .map_err(|error| io_detail(&error))?;
    let from = inv.flag("from");
    if from.is_empty() {
        let label = if name.is_empty() { base(&dir) } else { name };
        super::write_empty_definition(tmp.path(), label)?;
    } else {
        let source = absolute(Path::new(from))?;
        let mut files = bundle::read_input(&source)?;
        let mut pm = libraries::load_pinned("pm")?.allocate()?;
        let mut manifest = String::from_utf8(files.remove(MANIFEST).unwrap())
            .map_err(|_| "agentpack.toml is not valid UTF-8")?;
        let project = decode_manifest(&mut pm, &manifest, base(tmp.path()))?;
        for (module, dependency) in document::table(&project["dependencies"]) {
            if let Some(value) = dependency["table"]["path"]
                .as_str()
                .filter(|value| !Path::new(value).is_absolute())
            {
                let value = absolute(&source.join(value))?;
                manifest = document::set(
                    &manifest,
                    &["dependencies"],
                    module,
                    &format!("{{ path = {} }}", quoted(&value.to_string_lossy())),
                    false,
                )?;
            }
        }
        decode_manifest(&mut pm, &manifest, base(tmp.path()))?;
        files.insert(MANIFEST.into(), manifest.into_bytes());
        for (name, bytes) in files {
            private_file(&tmp.path().join(name), &bytes)?;
        }
        lock::load(&mut pm, tmp.path()).map_err(|error| error.message)?;
        bundle::validate_contract(tmp.path())?;
    }
    if existing {
        let mut published = Vec::new();
        for name in [MANIFEST, LOCK, "contract.json"] {
            if !tmp.path().join(name).is_file() {
                continue;
            }
            let path = dir.join(name);
            if let Err(error) = fs::hard_link(tmp.path().join(name), &path) {
                for path in published {
                    let _ = fs::remove_file(path);
                }
                return Err(format!("publish environment: {}", io_detail(&error)).into());
            }
            published.push(path);
        }
    } else {
        publish(tmp.path(), &dir)?;
    }
    drop(guard);
    if !quiet {
        println!("Created external environment at {}", dir.display());
    }
    Ok(())
}

fn publication_lock(dir: &Path, suffix: &str) -> Result<fs::File, String> {
    let parent = dir
        .parent()
        .ok_or("environment destination has no parent")?;
    fs::create_dir_all(parent).map_err(|error| io_detail(&error))?;
    let mut path = dir.as_os_str().to_owned();
    path.push(suffix);
    if fs::symlink_metadata(&path).is_ok_and(|info| !info.is_file()) {
        return Err("environment publication lock must be a regular file".into());
    }
    let guard = fs::OpenOptions::new()
        .write(true)
        .read(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|error| io_detail(&error))?;
    guard.lock().map_err(|error| io_detail(&error))?;
    Ok(guard)
}

fn publish(temporary: &Path, dir: &Path) -> Result<(), String> {
    if !matches!(dir.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound) {
        return Err(format!(
            "environment destination appeared during initialization: {}",
            dir.display()
        ));
    }
    fs::rename(temporary, dir).map_err(|error| {
        format!(
            "publish environment {}: {}",
            dir.display(),
            io_detail(&error)
        )
    })
}

fn private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("create {}: {}", path.display(), io_detail(&error)))?;
    file.write_all(bytes)
        .map_err(|error| format!("write {}: {}", path.display(), io_detail(&error)))
}

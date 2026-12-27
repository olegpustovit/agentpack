use super::{
    Failure, Handle, Invocation, LOCK, MANIFEST, Path, PathBuf, Roots, Sha256, Value, atomic, base,
    decode_manifest, document, ensure_home, env, fs, github, hex, io_detail,
    lock::{self, Lock, Package},
    mode, quoted, read, stub,
};
use ap_abi::{ERR_OK, OP_PM_CACHE_VERIFY, OP_PM_DIGEST, OP_PM_PREPARE_PROJECT_TREE};
use sha2::Digest;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    path::Component,
};

pub(super) fn list(
    root: &Path,
    lock: Option<&Lock>,
    project: Option<&Value>,
    quiet: bool,
) -> Result<(), Failure> {
    let lock = lock.ok_or_else(|| missing_lock(root))?;
    if quiet {
        return Ok(());
    }
    println!("MODULE\tKIND\tSCOPE\tSELECTOR\tCOMMIT");
    for pkg in &lock.packages {
        let selector = if pkg.direct {
            project.map_or_else(String::new, |p| {
                dependency_selector(&p["dependencies"][&pkg.module])
            })
        } else {
            String::new()
        };
        let scope = if pkg.direct { "direct" } else { "transitive" };
        let commit = pkg.commit.chars().take(12).collect::<String>();
        println!(
            "{}\t{}\t{scope}\t{selector}\t{commit}",
            pkg.module, pkg.kind
        );
    }
    Ok(())
}

fn dependency_selector(dep: &Value) -> String {
    if let Some(short) = dep["short"].as_str() {
        return if short.is_empty() { "HEAD" } else { short }.to_owned();
    }
    if let Some(table) = dep["table"].as_object() {
        for field in ["path", "commit", "branch", "tag", "version"] {
            if let Some(value) = table.get(field).and_then(Value::as_str) {
                return format!("{field}:{value}");
            }
        }
        return "HEAD".into();
    }
    String::new()
}

pub(super) fn missing_lock(root: &Path) -> String {
    format!(
        "read lockfile {}: lstat {}: no such file or directory",
        root.join(LOCK).display(),
        root.join(LOCK).display()
    )
}

pub(super) fn valid_cache_key(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn run(
    inv: &Invocation,
    args: &[&str],
    pm: &mut Handle,
    home: &Path,
    roots: &Roots,
    manifest: Option<String>,
    project: Option<Value>,
    previous: Option<Lock>,
    progress: bool,
) -> Result<(), Failure> {
    let action = inv.command.path;
    let root = &roots.definition;
    let path_base = crate::gateway::projects::pack::path_base(home, root, &roots.workspace);
    let quiet = inv.global("quiet") == "true";
    ensure_home(home)?;
    let mut previous = previous.unwrap_or_default();
    let original_pins = previous.packages.clone();
    let mut project = project.unwrap_or(Value::Null);
    let mut proposed = None;
    let mut changed_key = String::new();
    let mut added = Vec::new();
    let mut remote = github::Client::new(home);
    if action == "add" {
        let plugin = inv.changed("plugin").then(|| inv.flag("plugin"));
        if !quiet {
            if let Some(plugin) = plugin {
                println!("Adding: plugin {} of marketplace {}", plugin, args[0]);
            } else {
                println!("Adding: {}", args[0]);
            }
        }
        let local = plugin
            .is_none()
            .then(|| fs::canonicalize(path_base.join(args[0])))
            .and_then(Result::ok)
            .filter(|path| path.is_dir());
        let text = manifest
            .clone()
            .unwrap_or_else(|| stub(base(root), "0.0.1"));
        if let Some(source) = local {
            changed_key = base(&source).to_owned();
            let relative = relative_path(path_base, &source)?;
            let spec = format!("{{ path = {} }}", quoted(&relative));
            proposed = Some(document::set(
                &text,
                &["dependencies"],
                &changed_key,
                &spec,
                false,
            )?);
            added.push(changed_key.clone());
        } else if plugin.is_none() && args[0].trim().starts_with("library/") {
            let pin = library_pin(pm, home, args[0].trim(), true)?;
            let entry = format!("{{ commit = {} }}", quoted(&pin.commit));
            proposed = Some(document::set(
                &text,
                &["dependencies"],
                &pin.module,
                &entry,
                false,
            )?);
            added.push(pin.module.clone());
            previous.packages.retain(|p| p.module != pin.module);
            previous.packages.push(pin);
        } else {
            let source = match plugin {
                Some(plugin) => remote.catalog_plugin(pm, args[0], plugin)?,
                None => github::Source::from_spec(args[0])?,
            };
            let reference = source.reference.clone();
            let module = source.module();
            let old = previous.packages.iter().find(|p| p.module == module);
            let incoming = match remote.package(pm, source, &reference, old, false, false) {
                Ok(pkg) => vec![(reference, pkg)],
                Err(github::FetchError::Marketplace(entries)) if plugin.is_none() => {
                    let mut selected = Vec::with_capacity(entries.len());
                    for (name, source) in entries {
                        let module = source.module();
                        let reference = source.reference.clone();
                        let old = previous.packages.iter().find(|p| p.module == module);
                        let pkg = remote.package(pm, source, &reference, old, false, false).map_err(
                            |error| {
                                format!("plugin {name} of {}: {}", args[0], String::from(error))
                            },
                        )?;
                        selected.push((reference, pkg));
                    }
                    selected
                }
                Err(error) => return Err(String::from(error).into()),
            };
            let mut text = text;
            for (reference, pkg) in incoming {
                let value = if reference == "HEAD" {
                    "{}".to_owned()
                } else {
                    quoted(&reference)
                };
                text = document::set(&text, &["dependencies"], &pkg.module, &value, true)?;
                added.push(pkg.module.clone());
                previous.packages.retain(|p| p.module != pkg.module);
                previous.packages.push(pkg);
            }
            proposed = Some(text);
        }
    } else if project.is_null() {
        return Err("agentpack.toml required".into());
    }
    if action == "remove" {
        changed_key = select(path_base, &project, args[0])?;
        let text = document::remove(
            manifest.as_deref().unwrap(),
            &["dependencies", &changed_key],
        )?
        .ok_or_else(|| format!("dependency not found: {}", args[0]))?;
        proposed = Some(mode::remove_dependency(text, &project, &changed_key)?);
    }
    let selected = if action == "update" {
        args.iter()
            .map(|spec| select(root, &project, spec))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    if let Some(proposed) = proposed.as_deref() {
        project = decode_manifest(pm, proposed, base(root))?;
    }
    let refresh = action == "lock" && inv.flag("update") == "true" || action == "update";
    let packages = resolve(
        pm,
        home,
        path_base,
        &project,
        &previous,
        progress,
        refresh,
        false,
        true,
        &selected,
        &mut remote,
    )?;
    let mut lock = lock::empty(
        project["name"].as_str().unwrap_or(base(root)),
        project["version"].as_str().unwrap_or("0.0.1"),
    );
    lock.packages = packages;
    lock.config = std::mem::take(&mut previous.config);
    let entries = super::mcp::entries(home, root, &lock, &project);
    lock.mcp_servers = super::mcp::records(
        entries,
        previous.mcp_servers,
        super::mcp::Pin {
            resolve: matches!(action, "lock" | "add") || action == "update" && args.is_empty(),
            allow_unpinned: inv.flag("allow-unpinned-mcp") == "true",
            refresh,
            soft: action == "add",
        },
    )?;
    if let Some(proposed) = proposed {
        let path = root.join(MANIFEST);
        atomic(&path, &proposed)?;
        if let Err(error) = lock.save(root) {
            let restored = match manifest {
                Some(original) => atomic(&path, &original),
                None => fs::remove_file(&path).map_err(|error| io_detail(&error)),
            };
            return Err(match restored {
                Ok(()) => error,
                Err(restore) => format!("{error}; restore {MANIFEST}: {restore}"),
            }
            .into());
        }
    } else {
        lock.save(root)?;
    }
    for change in lock_changes(&original_pins, &lock.packages, false) {
        eprintln!("warning: pack.lock: {change}");
    }
    if matches!(action, "lock" | "add") {
        super::mcp::report_unpinned(&lock);
    }
    if !quiet {
        let path = root.join(LOCK);
        match action {
            "lock" => println!(
                "Wrote {} ({} package(s)).",
                path.display(),
                lock.packages.len()
            ),
            "update" if args.is_empty() => println!(
                "Updated floating dependencies and refreshed {} ({} package(s)).",
                path.display(),
                lock.packages.len()
            ),
            "update" => println!(
                "Updated {} and refreshed {}.",
                args.join(", "),
                path.display()
            ),
            "add" => {
                if added.len() > 1 {
                    println!(
                        "The marketplace lists {} plugins; added each one.",
                        added.len()
                    );
                }
                for module in added {
                    println!("Recorded {module} in agentpack.toml and refreshed pack.lock.");
                }
            }
            "remove" => println!(
                "Removed {changed_key} from {} and refreshed {}.",
                root.join(MANIFEST).display(),
                path.display()
            ),
            _ => unreachable!(),
        }
    }
    Ok(())
}

pub(super) fn lock_changes(before: &[Package], after: &[Package], membership: bool) -> Vec<String> {
    let mut changes = Vec::new();
    let before: BTreeMap<_, _> = before.iter().map(|pkg| (pkg.module.as_str(), pkg.commit.as_str())).collect();
    let after: BTreeMap<_, _> = after.iter().map(|pkg| (pkg.module.as_str(), pkg.commit.as_str())).collect();
    for (&module, &commit) in &after {
        match before.get(module) {
            Some(&old) if old != commit => changes.push(format!("{module} moved from commit {old} to {commit}")),
            None if membership => changes.push(format!("added {module} at commit {commit}")),
            _ => {}
        }
    }
    if membership {
        changes.extend(before.keys().filter(|module| !after.contains_key(*module)).map(|module| format!("removed {module}")));
    }
    changes.sort_unstable();
    changes
}

fn select(root: &Path, project: &Value, spec: &str) -> Result<String, String> {
    let deps = &project["dependencies"];
    if deps.get(spec).is_some() {
        return Ok(spec.to_owned());
    }
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("empty remove spec".into());
    }
    if let Ok(path) = fs::canonicalize(root.join(spec)) {
        let key = base(&path);
        if path.is_dir() && deps.get(key).is_some() {
            return Ok(key.to_owned());
        }
    }
    let base = spec.split_once('@').map_or(spec, |(base, _)| base);
    let base = base.trim_matches('/');
    if base.starts_with("library/") && deps.get(base).is_some() {
        return Ok(base.to_owned());
    }
    if !base.contains('/') {
        let tail = base.to_ascii_lowercase();
        let suffix = format!("/{tail}");
        let matches: Vec<_> = document::table(deps)
            .map(|(key, _)| key)
            .filter(|key| {
                let key = key.to_ascii_lowercase();
                key == tail || key.ends_with(&suffix)
            })
            .collect();
        return match matches.as_slice() {
            [key] => Ok((*key).to_owned()),
            [] => Err(format!(
                "module id must start with github.com/<owner>/<repo>[/…], got {spec:?}"
            )),
            _ => Err(format!(
                "ambiguous remove spec {spec:?} matches multiple dependencies ({}); specify a fuller owner/repo/path",
                matches.join(", ")
            )),
        };
    }
    let mut path = base
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("github.com/")
        .split('/');
    let owner = path.next().unwrap_or_default().to_ascii_lowercase();
    let repo = path
        .next()
        .unwrap_or_default()
        .trim_end_matches(".git")
        .to_ascii_lowercase();
    let rest = path.collect::<Vec<_>>();
    let tail = if matches!(rest.first(), Some(&"tree" | &"blob")) {
        rest.get(2..).unwrap_or_default()
    } else {
        &rest
    };
    let prefix = format!("github.com/{owner}/{repo}");
    let key = if tail.is_empty() {
        prefix
    } else {
        format!("{prefix}/{}", tail.join("/"))
    };
    if deps.get(&key).is_some() {
        Ok(key)
    } else {
        Err(format!("dependency not found: {spec}"))
    }
}

fn relative_path(root: &Path, path: &Path) -> Result<String, String> {
    let mut from = root.components().peekable();
    let mut to = path.components().peekable();
    while from.peek().is_some() && from.peek() == to.peek() {
        from.next();
        to.next();
    }
    if from
        .peek()
        .is_some_and(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    {
        return Err(format!(
            "cannot make {} relative to {}",
            path.display(),
            root.display()
        ));
    }
    let mut relative = PathBuf::new();
    for _ in from {
        relative.push("..");
    }
    relative.extend(to);
    Ok(if relative.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        relative
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/")
    })
}

#[derive(Default)]
struct Constraints {
    commit: String,
    tag: String,
    branch: String,
    versions: Vec<String>,
}

impl Constraints {
    fn parse(name: &str, value: &Value, source: Option<&github::Source>) -> Result<Self, String> {
        let table = &value["table"];
        if source.is_none() {
            if name.contains('@') || !table.is_object() || ["path", "tag", "branch", "version"].iter().any(|field| !table[*field].is_null()) {
                return Err("Library dependencies require an empty table or an exact commit".into());
            }
            let commit = table["commit"].as_str().unwrap_or_default();
            if table.get("commit").is_some() && !valid_cache_key(commit) {
                return Err("Library dependencies require a 64-digit lowercase commit".into());
            }
            return Ok(Self { commit: commit.into(), ..Self::default() });
        }
        if table["path"].is_string() {
            return Err("path dependencies should be resolved before constraint parsing".into());
        }
        let mut fields = ["commit", "branch", "tag", "version"].into_iter()
            .filter_map(|field| table[field].as_str().map(|value| (field, value)));
        let field = fields.next();
        if fields.next().is_some() {
            return Err("dependency table may only specify one of commit, tag, branch, version".into());
        }
        let mut pins = Self::default();
        match field {
            Some(("commit", commit)) => pins.commit = commit.to_ascii_lowercase(),
            Some(("tag", tag)) => pins.tag = tag.into(),
            Some(("branch", branch)) => pins.branch = branch.into(),
            Some(("version", version)) => {
                github::version_requirements(version)?;
                pins.versions.push(version.trim().into());
            }
            Some(_) => unreachable!(),
            None => {
                let reference = value["short"].as_str().map(str::trim).filter(|s| !s.is_empty())
                    .unwrap_or(&source.unwrap().reference);
                if github::full_sha(reference) {
                    pins.commit = reference.to_ascii_lowercase();
                } else if github::version_requirements(reference).is_ok() {
                    pins.versions.push(reference.into());
                } else if reference != "HEAD" {
                    pins.tag = reference.into();
                }
            }
        }
        Ok(pins)
    }

    fn merge(&mut self, incoming: Self) -> Result<(), String> {
        for (old, new, kind) in [
            (&mut self.commit, incoming.commit, "commit pins"),
            (&mut self.tag, incoming.tag, "tags"),
            (&mut self.branch, incoming.branch, "branches"),
        ] {
            if new.is_empty() {
                continue;
            }
            if !old.is_empty() && *old != new {
                return Err(format!("conflicting {kind} for the same module: {old} vs {new}"));
            }
            *old = new;
        }
        self.versions.extend(incoming.versions);
        Ok(())
    }
}

pub(super) fn update_source(module: &str, value: &Value) -> Option<github::Source> {
    if !module.starts_with("github.com/") || value.is_null() || value["table"]["tag"].is_string() {
        return None;
    }
    let mut source = github::Source::from_spec(module).ok()?;
    let pins = Constraints::parse(module, value, Some(&source)).ok()?;
    if !pins.versions.is_empty() {
        return None;
    }
    source.reference = [pins.branch, pins.tag].into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| "HEAD".into());
    Some(source)
}

struct Dependency {
    source: Option<github::Source>,
    pins: Constraints,
    direct: bool,
}

fn nested(pm: &mut Handle, home: &Path, package: &Package) -> Result<Value, String> {
    let cache = home.join("cache").join(&package.cache_key);
    let Some(text) = read(&cache.join(MANIFEST))? else {
        return Ok(Value::Null);
    };
    Ok(decode_manifest(pm, &text, base(&cache))?["dependencies"].take())
}

fn enqueue(
    name: &str,
    value: &Value,
    parent: Option<&str>,
    graph: &mut BTreeMap<String, Dependency>,
    queue: &mut Vec<String>,
    packages: &mut BTreeMap<String, Package>,
    progress: bool,
) -> Result<(), String> {
    let source = if name.starts_with("library/") { None } else {
        if !name.starts_with("github.com/") {
            return Err(format!("module id must start with github.com/<owner>/<repo>[/…], got {name:?}"));
        }
        Some(github::Source::from_spec(name)?)
    };
    let module = source.as_ref().map_or_else(|| name.into(), github::Source::module);
    let pins = Constraints::parse(name, value, source.as_ref())?;
    if let Some(dependency) = graph.get_mut(&module) {
        let was_exact = !dependency.pins.commit.is_empty();
        dependency.pins.merge(pins).map_err(|error| match parent {
            Some(parent) if !parent.is_empty() => format!("{module} (required by {parent}): {error}"),
            _ => error,
        })?;
        dependency.direct |= parent.is_none();
        let commit = &dependency.pins.commit;
        if let Some(previous) = packages.get(&module).filter(|p| !commit.is_empty() && p.commit != *commit) {
            let parent = parent.unwrap_or_default();
            if was_exact {
                return Err(format!("transitive dependency {module:?} must be at commit {commit} (required by {parent}), but is already pinned at {}", previous.commit));
            }
            if progress {
                let short: String = commit.chars().take(12).collect();
                eprintln!("Pinning {module} at {short} required by {parent}");
            }
            packages.remove(&module);
            queue.push(module);
        }
    } else {
        graph.insert(module.clone(), Dependency { source, pins, direct: parent.is_none() });
        queue.push(module);
    }
    Ok(())
}

pub(super) fn resolve(
    pm: &mut Handle,
    home: &Path,
    root: &Path,
    project: &Value,
    previous: &Lock,
    progress: bool,
    refresh: bool,
    repair: bool,
    record_hashes: bool,
    selected: &[String],
    remote: &mut github::Client<'_>,
) -> Result<Vec<Package>, String> {
    let mut packages = BTreeMap::new();
    let mut graph = BTreeMap::new();
    let mut queue = Vec::new();
    let mut from_paths = Vec::new();
    for (name, value) in document::table(&project["dependencies"]) {
        let path = value["table"]["path"].as_str().filter(|_| !name.starts_with("library/"));
        let Some(relative) = path else {
            continue;
        };
        if progress {
            eprintln!("Copying {name}");
        }
        let source = super::canonical(&root.join(relative)).map_err(|_| {
            format!("path dependency {name:?} points to {relative:?} which does not exist")
        })?;
        if !source.is_dir() {
            return Err(format!("path dependency {name:?} at {:?} is not a directory", source.display().to_string()));
        }
        let package = install_path(pm, home, &source, name, previous, repair, remote)?;
        for (key, dependency) in document::table(&nested(pm, home, &package)?) {
            if dependency["table"]["path"].is_string() && !key.starts_with("library/") {
                return Err(format!("transitive path dependencies are not supported (found in path dep {name:?})"));
            }
            from_paths.push((key.to_owned(), dependency.clone()));
        }
        packages.insert(name.to_owned(), package);
    }
    for (name, value) in document::table(&project["dependencies"]) {
        if packages.contains_key(name) {
            continue;
        }
        enqueue(name, value, None, &mut graph, &mut queue, &mut packages, progress)?;
    }
    from_paths.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, value) in from_paths {
        enqueue(&name, &value, Some(""), &mut graph, &mut queue, &mut packages, progress)?;
    }
    while !queue.is_empty() {
        let wave = std::mem::take(&mut queue);
        let mut fetched = Vec::with_capacity(wave.len());
        for module in wave {
            if packages.contains_key(&module) {
                continue;
            }
            let dependency = &graph[&module];
            let pins = &dependency.pins;
            let old = previous.packages.iter().find(|p| p.module == module);
            if progress {
                eprintln!("Resolving {module}");
            }
            let mut package = if let Some(source) = &dependency.source {
                let selected = selected.is_empty() || selected.iter().any(|name| {
                    github::Source::from_spec(name).is_ok_and(|source| source.module() == module)
                });
                let refresh = pins.commit.is_empty() && refresh && selected;
                let reference = remote.resolve_ref(pm, source, &pins.commit, &pins.versions, &pins.tag, &pins.branch, old, refresh)?;
                if let Some(old) = old.filter(|old| {
                    !record_hashes && !refresh && old.commit == reference && old.content_hash.is_empty()
                        && valid_cache_key(&old.cache_key)
                        && {
                            let slot = home.join("cache").join(&old.cache_key);
                            slot.symlink_metadata().is_ok_and(|info| info.is_dir())
                                && fs::read_dir(slot).is_ok_and(|mut files| files.next().is_some_and(|entry| entry.is_ok()))
                        }
                }) {
                    old.clone()
                } else {
                    remote.package(pm, source.clone(), &reference, old, refresh, repair).map_err(String::from)?
                }
            } else {
                let commit = (!pins.commit.is_empty()).then_some(pins.commit.as_str())
                    .or_else(|| old.map(|pin| pin.commit.as_str()));
                let spec = commit.map_or_else(|| module.clone(), |commit| format!("{module}@{commit}"));
                library_pin(pm, home, &spec, false)?
            };
            package.direct = dependency.direct;
            if dependency.source.is_some() {
                fetched.push((module.clone(), nested(pm, home, &package)?));
            }
            packages.insert(module, package);
        }
        for (parent, children) in fetched {
            for (name, value) in document::table(&children) {
                enqueue(name, value, Some(&parent), &mut graph, &mut queue, &mut packages, progress)?;
            }
        }
    }
    Ok(packages.into_values().collect())
}

pub(super) fn library_pin(pm: &mut Handle, home: &Path, spec: &str, live: bool) -> Result<Package, String> {
    let value = crate::gateway::projects::library::saved::cache::pin(pm, home, spec, live)?;
    serde_json::from_value(value).map_err(|_| "invalid Library package pin".into())
}

pub(crate) fn path_package_files(source: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut walk = ignore::WalkBuilder::new(source);
    walk.hidden(false)
        .ignore(false)
        .require_git(false)
        .git_global(true)
        .filter_entry(|entry| entry.depth() == 0 || entry.file_name() != ".git");
    for entry in walk.build() {
        let entry =
            entry.map_err(|error| format!("walk source tree {}: {error}", source.display()))?;
        if entry.file_type().is_some_and(|kind| kind.is_file()) {
            files.push(entry.into_path());
        }
    }

    #[cfg(unix)]
    files.sort_unstable();
    #[cfg(windows)]
    files.sort_unstable_by(|left, right| {
        left.as_os_str().as_encoded_bytes().cmp(right.as_os_str().as_encoded_bytes())
    });
    Ok(files)
}

pub(crate) fn skill_names(root: &Path, require_marker: bool) -> Result<BTreeSet<String>, String> {
    let read = || -> io::Result<_> {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
            Err(error) => return Err(error),
        };
        let mut names = BTreeSet::new();
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir() && (!require_marker || entry.path().join("SKILL.md").is_file()) {
                names.insert(entry.file_name().to_string_lossy().to_lowercase());
            }
        }
        Ok(names)
    };
    read().map_err(|error| format!("open {}: {}", root.display(), io_detail(&error)))
}

fn install_path(
    pm: &mut Handle,
    home: &Path,
    source: &Path,
    name: &str,
    previous: &Lock,
    repair: bool,
    client: &mut github::Client<'_>,
) -> Result<Package, String> {
    let cache = home.join("cache");
    let staged = tempfile::Builder::new()
        .prefix(".agentpack-pkg-")
        .tempdir_in(&cache)
        .map_err(|error| format!("create cache staging directory: {error}"))?;
    let files = path_package_files(source)?;
    let mut content = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    for path in files {
        let relative = path
            .strip_prefix(source)
            .expect("walker remains inside source");
        content.update(relative.as_os_str().as_encoded_bytes());
        content.update([0]);
        let out = staged.path().join(relative);
        fs::create_dir_all(out.parent().unwrap())
            .map_err(|error| format!("create cache directory: {error}"))?;
        let mut input =
            fs::File::open(&path).map_err(|error| format!("open {}: {error}", path.display()))?;
        let mode = input
            .metadata()
            .map_err(|error| format!("inspect {}: {error}", path.display()))?;
        if !mode.is_file() || path.symlink_metadata().is_ok_and(|info| !info.is_file()) {
            return Err(format!(
                "source file {} changed during copy",
                path.display()
            ));
        }
        let mut output =
            fs::File::create(&out).map_err(|error| format!("create {}: {error}", out.display()))?;
        loop {
            let n = input
                .read(&mut buffer)
                .map_err(|error| format!("read {}: {error}", path.display()))?;
            if n == 0 {
                break;
            }
            output
                .write_all(&buffer[..n])
                .map_err(|error| format!("write {}: {error}", out.display()))?;
            content.update(&buffer[..n]);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            output
                .set_permissions(fs::Permissions::from_mode(
                    0o644 | mode.permissions().mode() & 0o111,
                ))
                .map_err(|error| format!("set mode {}: {error}", out.display()))?;
        }
        #[cfg(windows)]
        {
            use crate::platform::staging::{executable, set_executable};
            let execute = executable(&path)
                .map_err(|error| format!("read mode {}: {error}", path.display()))?;
            set_executable(&out, execute)
                .map_err(|error| format!("set mode {}: {error}", out.display()))?;
        }
    }
    let commit = hex(&content.finalize())[..40].to_owned();
    let canonical = source
        .to_str()
        .ok_or("path dependency is not valid UTF-8")?;
    let cache_key = hex(&Sha256::digest(format!("path:{canonical}\0{commit}")));
    let url = url::Url::from_file_path(source)
        .map_err(|_| "path dependency requires an absolute file path")?
        .to_string();
    let manifest = read(&staged.path().join(MANIFEST))?
        .map(|text| decode_manifest(pm, &text, base(staged.path())))
        .transpose()?;
    let prepared = prepare(pm, staged.path(), manifest.as_ref())?;
    let content_hash = String::from_utf8(prepared[1..].to_vec())
        .map_err(|_| "PM returned an invalid package digest")?;
    let old = previous
        .packages
        .iter()
        .find(|pkg| pkg.cache_key == cache_key && !pkg.content_hash.is_empty());
    if let Some(old) = old {
        if old.content_hash != content_hash {
            return Err(format!(
                "content hash mismatch for {name}: nothing was cached or staged"
            ));
        }
    }
    let pkg = Package {
        module: name.into(),
        direct: true,
        kind: if prepared[0] == 1 { "skill" } else { "plugin" }.into(),
        url,
        owner: "path".into(),
        repo: name.into(),
        commit,
        cache_key,
        content_hash,
        ..Package::default()
    };
    let destination = cache.join(&pkg.cache_key);
    if destination.exists() {
        #[cfg(any(unix, windows))]
        if repair && old.is_some() {
            if let Some(previous) = cache_mismatch(pm, home, &pkg)? {
                github::replace_cache_tree(staged.path(), &destination)?;
                client.record_repair(&pkg, &previous)?;
            }
            return Ok(pkg);
        }
        #[cfg(not(any(unix, windows)))]
        let _ = (repair, client);
        verify(pm, home, &pkg)?;
    } else if let Err(error) = fs::rename(staged.path(), &destination) {
        if !destination.exists() {
            return Err(format!(
                "publish cache entry {}: {error}",
                destination.display()
            ));
        }
        verify(pm, home, &pkg)?;
    }
    Ok(pkg)
}

pub(super) fn prepare(
    pm: &mut Handle,
    path: &Path,
    project: Option<&Value>,
) -> Result<Vec<u8>, String> {
    let mut args: Vec<&[u8]> = vec![path.as_os_str().as_encoded_bytes(), &[]];
    if let Some(project) = project {
        args.extend(
            ["name", "version", "description"]
                .map(|key| project[key].as_str().unwrap_or_default().as_bytes()),
        );
    }
    let (status, [data]) = pm.invoke(OP_PM_PREPARE_PROJECT_TREE, &args, 8192)?;
    if status != ERR_OK
        || data.len() != 1 + "sha256-tree-v2:".len() + 64
        || !matches!(data[0], 1 | 2)
    {
        return Err(format!(
            "invalid cache layout: {} is not a package: it has no SKILL.md, plugin manifest (.claude-plugin, .cursor-plugin, .codex-plugin or .omp-plugin), agentpack.toml or marketplace manifest",
            path.display()
        ));
    }
    Ok(data)
}

pub(crate) fn verify(pm: &mut Handle, home: &Path, pkg: &Package) -> Result<(), String> {
    let Some(actual) = cache_mismatch(pm, home, pkg)? else {
        return Ok(());
    };
    let path = home.join("cache").join(&pkg.cache_key);
    eprintln!(
        "content hash mismatch: {}\n  expected  {}\n  actual    {}\n  cache     {}\n  commit    {}\n  repair    agentpack sync --repair   (re-fetches the commit and verifies it again)",
        pkg.module,
        pkg.content_hash,
        actual,
        path.display(),
        pkg.commit
    );
    Err(format!(
        "content hash mismatch for {}: nothing was staged from the cache entry",
        pkg.module
    ))
}

pub(super) fn cache_mismatch(
    pm: &mut Handle,
    home: &Path,
    pkg: &Package,
) -> Result<Option<String>, String> {
    if pkg.cache_key.is_empty() || pkg.content_hash.is_empty() {
        return Ok(None);
    }
    if !valid_cache_key(&pkg.cache_key) {
        return Err(format!("invalid cache key for {}", pkg.module));
    }
    let path = home.join("cache").join(&pkg.cache_key);
    match path.symlink_metadata() {
        Ok(info) if info.is_dir() => (),
        Ok(_) => return Err(format!("verify {}: package tree {} is not a directory", pkg.module, path.display())),
        Err(error) => return Err(format!("verify {}: inspect package tree {}: lstat {}: {}", pkg.module, path.display(), path.display(), io_detail(&error))),
    }
    let bytes = path.as_os_str().as_encoded_bytes();
    let (status, _) =
        pm.invoke::<0>(OP_PM_CACHE_VERIFY, &[bytes, pkg.content_hash.as_bytes()], 0)?;
    if status == ERR_OK {
        return Ok(None);
    }
    let (status, [actual]) = pm.invoke(OP_PM_DIGEST, &[bytes], 79)?;
    if status != ERR_OK {
        return Err(format!(
            "verify {}: cannot hash package tree {}",
            pkg.module,
            path.display()
        ));
    }
    Ok(Some(String::from_utf8_lossy(&actual).into_owned()))
}

pub(super) fn check_cache_integrity(pm: &mut Handle, home: &Path, lock: &Lock) -> Result<(), String> {
    for package in &lock.packages {
        if let Some(actual) = cache_mismatch(pm, home, package)? {
            let path = home.join("cache").join(&package.cache_key);
            let module = &package.module;
            let expected = &package.content_hash;
            let commit = &package.commit;
            return Err(format!("content hash mismatch for {module}: the cache entry {} is {actual} but pack.lock pins {expected}; nothing was staged from it; inspect the directory, then run \x60agentpack sync --repair\x60 to re-fetch commit {commit} and verify it again", path.display()));
        }
    }
    for package in lock.packages.iter().filter(|package| !package.cache_key.is_empty()) {
        if !valid_cache_key(&package.cache_key) {
            return Err(format!("invalid cache key for {}", package.module));
        }
        let root = home.join("cache").join(&package.cache_key);
        let ready = [".claude-plugin", ".cursor-plugin", ".codex-plugin", ".omp-plugin"].into_iter()
            .any(|vendor| root.join(vendor).join("plugin.json").is_file());
        let ready = ready || package.kind != "plugin" && ["SKILL.md", "agentpack.toml", ".claude-plugin/marketplace.json", ".cursor-plugin/marketplace.json", ".agents/plugins/marketplace.json", ".omp-plugin/marketplace.json"]
            .into_iter().any(|marker| root.join(marker).is_file());
        if !ready {
            let kind = if package.kind == "plugin" { "plugin" } else { "skill" };
            return Err(format!("{kind} cache not ready for {}", package.cache_key));
        }
    }
    Ok(())
}

const REQUIRE_VERIFIED: &str = "AGENTPACK_REQUIRE_VERIFIED";

pub(crate) fn require_verified() -> bool {
    env::var(REQUIRE_VERIFIED).is_ok_and(|value| matches!(value.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

pub(crate) fn check_unverified(lock: &Lock, root: &Path) -> Result<(), String> {
    let mut unverified: Vec<_> = lock.packages.iter().filter(|package| !package.cache_key.is_empty() && package.content_hash.is_empty())
        .map(|package| package.module.as_str()).collect();
    if unverified.is_empty() {
        return Ok(());
    }
    unverified.sort_unstable();
    if require_verified() {
        return Err(format!("{} has {} package(s) without a content hash ({}) and {REQUIRE_VERIFIED} is set; run \x60agentpack lock\x60 to record them", root.join(LOCK).display(), unverified.len(), unverified.join(", ")));
    }
    if lock.legacy_content_hashes != 0 {
        eprintln!("warning: pack.lock has v1 content hashes; run \x60agentpack lock\x60 to record v2 ({} package(s) are not verified)", unverified.len());
    } else {
        eprintln!("warning: {} package(s) in pack.lock have no content hash and are not verified; run \x60agentpack lock\x60 to record them", unverified.len());
    }
    Ok(())
}

pub(super) fn sync(
    inv: &Invocation,
    pm: &mut Handle,
    home: &Path,
    roots: Roots,
    project: Option<Value>,
    lock: Option<Lock>,
) -> Result<(), Failure> {
    ensure_home(home)?;
    let root = &roots.definition;
    let mode = match inv.global("mode") {
        "" => "default",
        mode => mode,
    };
    let selected = project.as_ref().and_then(|project| project["modes"].get(mode));
    let dry_run = inv.flag("dry-run") == "true";
    if dry_run && lock.is_none() {
        return Err(missing_lock(root).into());
    }
    if mode != "default" && selected.is_none() {
        return Err(format!("unknown mode: {mode}").into());
    }
    let quiet = inv.global("quiet") == "true";
    if dry_run {
        let lock = lock.as_ref().ok_or_else(|| missing_lock(root))?;
        if let Some(project) = &project {
            super::mode::validate_selectors(project, Some(lock), &roots.workspace, home, mode)?;
        }
        if !quiet {
            let skills = lock.packages.iter().filter(|p| p.kind == "skill").count();
            let plugins = lock.packages.iter().filter(|p| p.kind == "plugin").count();
            println!(
                "Dry-run: would sync {skills} skill(s), {plugins} plugin(s); {} skill(s) shadowed by plugins (omitted from staging); no changes made.",
                shadowed(pm, lock)?
            );
        }
        return Ok(());
    }
    if inv.flag("verify-only") == "true" {
        #[cfg(any(unix, windows))]
        let guard = project.as_ref().is_some_and(|p| document::table(&p["dependencies"]).next().is_some())
            .then(|| super::mutation(home, root)).transpose()?;
        #[cfg(any(unix, windows))]
        let refreshed = if guard.is_some() {
            let manifest = read(&root.join(MANIFEST))?.ok_or("agentpack.toml required")?;
            super::resolve_staging_dependencies(pm, home, root, &roots.workspace, manifest.as_bytes(), inv.flag("update-lock") == "true", inv.flag("repair") == "true", &mut github::Client::new(home))?;
            lock::load(pm, root).map_err(lock::Error::command_message)?
        } else {
            None
        };
        #[cfg(not(any(unix, windows)))]
        let refreshed: Option<Lock> = None;
        let lock = refreshed.as_ref().or(lock.as_ref()).ok_or_else(|| missing_lock(root))?;
        if let Some(project) = &project {
            super::mode::validate_selectors(project, Some(lock), &roots.workspace, home, mode)?;
        }
        check_unverified(lock, root)?;
        #[cfg(any(unix, windows))]
        if !lock.packages.is_empty() {
            crate::pm::frozen::restore_locked_cache(pm, home, lock.encode().as_bytes(), inv.flag("repair") == "true")?;
        }
        for pkg in &lock.packages {
            verify(pm, home, pkg)?;
        }
        let state = super::state_dir(home, root);
        let staging = Staging::read(&state, &super::mode_component(mode))?;
        verify_staging(pm, &staging, &state, root, mode)?;
        #[cfg(any(unix, windows))]
        crate::pm::frozen::verify_selected_skills(pm, home, &state, &roots.workspace, mode, &staging, selected, lock.encode().as_bytes())?;
        if !quiet {
            println!("Staging checks passed");
        }
        return Ok(());
    }
    if lock.is_none() && document::table(&project.unwrap_or_default()["dependencies"]).next().is_none() {
        return Err(missing_lock(root).into());
    }
    let options = crate::pm::frozen::SyncOptions {
        strict_external: inv.global("strict-external") == "true",
        refresh: inv.flag("update-lock") == "true",
        repair: inv.flag("repair") == "true",
        reuse: true,
        count_cache_entries: !quiet,
        allow_unverified: true,
        ..Default::default()
    };
    let (skills, plugins, entries) = crate::pm::frozen::synchronize(pm, root, &roots.workspace, mode, options)?;
    if !quiet {
        println!("Sync finished — {skills} skill(s), {plugins} plugin(s), {entries} cache index entr(ies). One merged bundle: agentpack-bundle.");
    }
    Ok(())
}

pub(super) fn shadowed(pm: &mut Handle, lock: &Lock) -> Result<usize, String> {
    if lock.packages.is_empty() {
        return Ok(0);
    }
    let mut packages = Vec::new();
    let mut disabled = Vec::new();
    for package in &lock.packages {
        packages.push(match package.kind.as_str() {
            "plugin" => b'p',
            "skill" => b's',
            _ => b'o',
        });
        for field in [
            &package.cache_key,
            &package.owner,
            &package.repo,
            &package.commit,
            &package.path,
        ] {
            if field.contains('\0') {
                return Err("invalid package overlay input".into());
            }
            packages.extend_from_slice(field.as_bytes());
            packages.push(0);
        }
    }
    for key in document::strings(&lock.config["disabledPlugins"]) {
        if key.contains('\0') {
            return Err("invalid package overlay input".into());
        }
        disabled.extend_from_slice(key.as_bytes());
        disabled.push(0);
    }
    let (status, [flags]) = pm.invoke(
        ap_abi::OP_PM_STAGE_OVERLAY,
        &[&packages, &disabled],
        lock.packages.len(),
    )?;
    if status != ERR_OK
        || flags.len() != lock.packages.len()
        || flags.iter().any(|flag| flag & !7 != 0)
    {
        return Err("invalid native package overlay decision".into());
    }
    Ok(flags.into_iter().filter(|flag| flag & 2 != 0).count())
}

fn verify_staging(
    pm: &mut Handle,
    staging: &Staging,
    state: &Path,
    definition: &Path,
    mode: &str,
) -> Result<(), String> {
    let changes = staged_drift(pm, staging, state, definition, mode, "", true)?.ok_or_else(|| format!("cannot verify staging: no sync by this version of agentpack has recorded what it staged for mode {mode:?}; run \x60agentpack sync\x60 once"))?;
    if changes.is_empty() {
        return Ok(());
    }
    eprintln!(
        "staged tree does not match the last sync\n  {}\n  fix       agentpack sync   (rebuilds staging from the verified cache and reports what it replaced)",
        changes.join("\n  ")
    );
    Err(format!(
        "staged tree does not match the last sync: {} file(s) differ",
        changes.len()
    ))
}

const STAGED_ROOTS: [(&str, &str); 7] = [
    ("agy", "agy/agentpack-bundle"),
    ("claude", "plugins/agentpack-bundle"),
    ("codex", "codex-home"),
    ("cursor", "cursor/agentpack-bundle"),
    ("grok", "grok/agentpack-bundle"),
    ("omp", "omp"),
    ("opencode", "opencode"),
];

pub(crate) struct Staging {
    pub(crate) generation: PathBuf,
    record: PathBuf,
    #[cfg(any(unix, windows))]
    _lease: Option<crate::launch::files::LockedFile>,
}

impl Staging {
    pub(crate) fn harness_root(
        &self,
        state: &Path,
        component: &str,
        target: &str,
    ) -> Result<PathBuf, String> {
        let (_, dir) = STAGED_ROOTS.iter()
            .find(|(name, _)| *name == target)
            .ok_or("unknown staged harness")?;
        let mut path = self.generation.join(dir);
        if target == "codex" {
            if let Some(selected) = read(
                &state
                    .join("codex-generations")
                    .join(format!("{component}.current")),
            )? {
                let selected = Path::new(selected.trim());
                if selected.is_absolute()
                    && selected
                        .components()
                        .all(|part| !matches!(part, Component::ParentDir))
                    && selected
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| {
                            name.strip_prefix("g-")
                                .is_some_and(|n| n.parse::<u32>().is_ok())
                        })
                {
                    path = selected.to_owned();
                } else {
                    return Err("invalid Codex staging generation".into());
                }
            }
        }
        Ok(path)
    }

    pub(super) fn manifest(&self) -> Result<Option<String>, String> {
        read(&self.record)
    }

    pub(crate) fn read(state: &Path, component: &str) -> Result<Self, String> {
        let hash = state.file_name().unwrap().to_string_lossy();
        let stage = env::var_os("AGENTPACK_STAGING_ROOT").map_or_else(
            || crate::libraries::staging_parent().join(format!("agentpack-{hash}")),
            |path| PathBuf::from(path).join("projects").join(hash.as_ref()),
        );
        let modes = stage.join("modes");
        #[cfg(any(unix, windows))]
        let published = crate::pm::frozen::lease_published(&modes, state, component)?;
        #[cfg(not(any(unix, windows)))]
        let published: Option<(PathBuf, ())> = None;
        let (generation, record) = match &published {
            Some((root, _)) => (root.clone(), root.join(".staged.json")),
            None => (
                modes.join(component),
                state.join(format!("staged-{component}.json")),
            ),
        };
        Ok(Self {
            generation,
            record,
            #[cfg(any(unix, windows))]
            _lease: published.map(|(_, lease)| lease),
        })
    }
}

pub(crate) fn staged_drift(
    pm: &mut Handle,
    staging: &Staging,
    state: &Path,
    definition: &Path,
    mode: &str,
    selected_target: &str,
    full: bool,
) -> Result<Option<Vec<String>>, String> {
    let component = super::mode_component(mode);
    let Some(staged) = staging.manifest()? else {
        return Ok(None);
    };
    let Ok(expected @ Value::Object(_)) = serde_json::from_str(&staged) else {
        return Ok(None);
    };
    let mut roots = Vec::new();
    let mut paths = Vec::new();
    let mut changes = Vec::new();
    for (target, _) in STAGED_ROOTS {
        if (!selected_target.is_empty() && target != selected_target)
            || expected.get(target).is_none()
        {
            continue;
        }
        let path = staging.harness_root(state, &component, target)?;
        if !path.is_dir() {
            if full && expected[target]
                .as_object()
                .is_some_and(|files| !files.is_empty())
            {
                changes.push(format!("missing   the staged {target} root"));
            }
            continue;
        }
        roots.extend_from_slice(target.as_bytes());
        roots.push(0);
        roots.extend_from_slice(path.as_os_str().as_encoded_bytes());
        roots.push(0);
        paths.push((target, path));
    }
    let agents = definition.join(".agents");
    let mut inputs = vec![agents.as_os_str().as_encoded_bytes(), &roots];
    if !full {
        inputs.push(b"metadata");
    }
    let (status, [actual]) = pm.invoke(
        ap_abi::OP_PM_STAGED_MANIFEST,
        &inputs,
        32 << 20,
    )?;
    if status != ERR_OK {
        return Err("cannot verify staged inventory on this platform".into());
    }
    let actual: Value =
        serde_json::from_slice(&actual).map_err(|e| format!("decode staged inventory: {e}"))?;
    for (target, path) in paths {
        for (relative, before) in document::table(&expected[target]) {
            let after = &actual[target][relative];
            let file = path.join(relative);
            if after.is_null() {
                changes.push(format!("missing   {}", file.display()));
            } else if !(before["project"] == true && after["project"] == true)
                && ["kind", "size", if full { "digest" } else { "mtime" }]
                    .iter()
                    .any(|key| before[*key] != after[*key])
            {
                changes.push(format!("modified  {}", file.display()));
            }
        }
        for (relative, _) in document::table(&actual[target]) {
            if expected[target].get(relative).is_none() {
                changes.push(format!("added     {}", path.join(relative).display()));
            }
        }
    }
    changes.sort_unstable();
    Ok(Some(changes))
}

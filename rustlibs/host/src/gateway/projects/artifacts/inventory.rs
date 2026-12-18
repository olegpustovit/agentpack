use super::{
    tree::{self, MAX_BYTES, MAX_FILES, TreeFile},
    *,
};
use pulldown_cmark::{Event, Parser, Tag};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Component,
    sync::LazyLock,
};

#[derive(PartialEq, Serialize)]
struct Blocker {
    code: &'static str,
    path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    target: String,
}

#[derive(Serialize)]
pub(in crate::gateway::projects) struct Item {
    pub id: String,
    kind: &'static str,
    pub name: String,
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
    blockers: Vec<Blocker>,
    #[serde(skip)]
    pub files: Vec<TreeFile>,
}

impl Item {
    fn new(kind: &'static str, name: String, path: String) -> Self {
        Self {
            id: format!("{kind}:{name}"),
            kind,
            name,
            paths: vec![path],
            content_hash: String::new(),
            blockers: Vec::new(),
            files: Vec::new(),
        }
    }

    fn block(&mut self, code: &'static str, path: &str, target: &str) {
        let blocker = Blocker {
            code,
            path: path.into(),
            target: target.into(),
        };
        if !self.blockers.contains(&blocker) {
            self.blockers.push(blocker);
        }
    }
}

pub(in crate::gateway::projects) fn discover(checkout: &Path) -> Result<Vec<Item>, Failure> {
    let mut items = BTreeMap::<String, Item>::new();
    let mut files = BTreeSet::new();
    let mut budget = Budget::default();
    for prefix in [".agents", ".claude"] {
        for (kind, component) in [
            ("skill", "skills"),
            ("command", "commands"),
            ("agent", "agents"),
        ] {
            let base = format!("{prefix}/{component}");
            if !roots(checkout, prefix, &base, kind, &mut items)? {
                continue;
            }
            scan(
                checkout,
                &base,
                component,
                kind,
                &mut items,
                &mut files,
                &mut budget,
            )?;
        }
    }
    let ignored = ignored_files(checkout, &files)?;
    for item in items.values_mut() {
        for src in item.paths.clone() {
            let portable = format!("skills/{}", item.name);
            let locations = item
                .files
                .iter()
                .map(|file| {
                    if item.kind == "skill" {
                        format!(
                            "{src}{}",
                            file.path.strip_prefix(&portable).unwrap_or_default()
                        )
                    } else {
                        src.clone()
                    }
                })
                .filter(|path| ignored.contains(path))
                .collect::<Vec<_>>();
            for path in locations {
                item.block("ignored_file", &path, "");
            }
        }
    }
    let mut folded = BTreeMap::<String, Vec<String>>::new();
    for id in items.keys() {
        folded
            .entry(id.to_uppercase())
            .or_default()
            .push(id.clone());
    }
    for group in folded.values().filter(|group| group.len() > 1) {
        for id in group {
            let item = items.get_mut(id).ok_or(FAILED)?;
            item.block("case_collision", &item.paths[0].clone(), "");
        }
    }
    Ok(items
        .into_values()
        .map(|mut item| {
            if !item.blockers.is_empty() {
                item.content_hash.clear();
                item.files.clear();
            }
            item
        })
        .collect())
}

#[derive(Serialize)]
pub(super) struct Duplicate<'a> {
    module: &'a str,
    commit: &'a str,
    #[serde(rename = "match")]
    kind: &'static str,
}

pub(super) fn duplicates<'a>(
    home: &Path,
    pins: &'a [crate::cli::definition::lock::Package],
    items: &[Item],
) -> (BTreeMap<String, Vec<Duplicate<'a>>>, bool) {
    if pins.is_empty() {
        return (BTreeMap::new(), true);
    }
    let Ok(mut pm) = libraries::load_pinned("pm").and_then(|lib| lib.allocate()) else {
        return (BTreeMap::new(), false);
    };
    let wanted = items
        .iter()
        .map(|item| {
            (
                item.id.to_uppercase(),
                (item.id.as_str(), item.content_hash.as_str()),
            )
        })
        .collect();
    compare(&mut pm, home, pins, &wanted, None)
}

pub(in crate::gateway::projects) fn providers<'a>(
    pm: &mut Handle,
    home: &Path,
    lock: &[u8],
    selected: impl IntoIterator<Item = &'a str>,
    replacement: Option<&str>,
) -> Result<bool, Failure> {
    let text = std::str::from_utf8(lock).map_err(|_| FAILED)?;
    let pins = crate::cli::definition::lock::load_text(pm, Path::new("pack.lock"), text)
        .map_err(|_| FAILED)?;
    let wanted = selected
        .into_iter()
        .map(|id| (id.to_uppercase(), (id, "")))
        .collect();
    let (matches, complete) = compare(pm, home, &pins.packages, &wanted, replacement);
    Ok(complete && matches.is_empty())
}

fn compare<'a>(
    pm: &mut Handle,
    home: &Path,
    pins: &'a [crate::cli::definition::lock::Package],
    wanted: &BTreeMap<String, (&str, &str)>,
    replacement: Option<&str>,
) -> (BTreeMap<String, Vec<Duplicate<'a>>>, bool) {
    let mut budget = Budget::default();
    let mut matches: BTreeMap<String, Vec<Duplicate<'_>>> = BTreeMap::new();
    let mut complete = true;
    for pin in pins {
        if replacement == Some(pin.module.as_str()) {
            continue;
        }
        let root = home.join("cache").join(&pin.cache_key);
        if !pin.content_hash.starts_with("sha256-tree-v2:")
            || pin.cache_key.len() != 64
            || !pin.cache_key.bytes().all(|b| b.is_ascii_hexdigit())
            || !root.symlink_metadata().is_ok_and(|info| info.is_dir())
            || !pm
                .invoke::<0>(
                    ap_abi::OP_PM_CACHE_VERIFY,
                    &[
                        root.as_os_str().as_encoded_bytes(),
                        pin.content_hash.as_bytes(),
                    ],
                    0,
                )
                .is_ok_and(|(status, _)| status == ap_abi::ERR_OK)
        {
            complete = false;
            continue;
        }
        match package_groups(&root, pin, wanted, &mut budget) {
            Ok(groups) => {
                for (id, mut group) in groups {
                    if !group.entrypoint {
                        continue;
                    }
                    let (item, content_hash) = wanted[&id];
                    group.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
                    let exact = !group.incomplete
                        && !group
                            .files
                            .windows(2)
                            .any(|pair| pair[0].path == pair[1].path)
                        && tree::digest(&group.files) == content_hash;
                    matches.entry(item.to_owned()).or_default().push(Duplicate {
                        module: &pin.module,
                        commit: &pin.commit,
                        kind: if exact { "exact" } else { "name_collision" },
                    });
                }
            }
            Err(_) => complete = false,
        }
    }
    for entries in matches.values_mut() {
        entries.sort_by_key(|entry| (entry.module, entry.commit));
    }
    (matches, complete)
}

#[derive(Default)]
struct PackageGroup {
    entrypoint: bool,
    incomplete: bool,
    bytes: usize,
    files: Vec<TreeFile>,
}

fn package_groups(
    root: &Path,
    pin: &crate::cli::definition::lock::Package,
    wanted: &BTreeMap<String, (&str, &str)>,
    budget: &mut Budget,
) -> Result<BTreeMap<String, PackageGroup>, Failure> {
    let mut groups = BTreeMap::<String, PackageGroup>::new();
    for (path, source) in package_sources(root, pin, budget)? {
        let Some((component, tail)) = path.split_once('/') else {
            continue;
        };
        let (kind, name, entrypoint) = match component {
            "skills" => match tail.split_once('/') {
                Some((name, file)) => ("skill", name, file == "SKILL.md"),
                None => continue,
            },
            "commands" | "agents" => match tail.rsplit_once('.') {
                Some((name, ext))
                    if ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("mdc") =>
                {
                    (component.trim_end_matches('s'), name, true)
                }
                _ => continue,
            },
            _ => continue,
        };
        let id = format!("{kind}:{name}").to_uppercase();
        if !wanted.contains_key(&id) {
            continue;
        }
        let group = groups.entry(id).or_default();
        if group.files.len() >= MAX_FILES {
            group.incomplete = true;
            continue;
        }
        let remaining = MAX_BYTES - group.bytes;
        let (data, executable) = tree::read(root, &source, remaining).map_err(|_| FAILED)?;
        if entrypoint && (data.len() > remaining || valid_entrypoint(kind, Path::new(&path), &data))
        {
            group.entrypoint = true;
        } else if entrypoint {
            continue;
        }
        if data.len() > remaining {
            group.incomplete = true;
            continue;
        }
        budget.visit(data.len())?;
        group.bytes += data.len();
        group.files.push(TreeFile {
            path,
            executable,
            data,
        });
    }
    Ok(groups)
}

fn package_sources(
    cache_entry: &Path,
    pin: &crate::cli::definition::lock::Package,
    budget: &mut Budget,
) -> Result<BTreeSet<(String, PathBuf)>, Failure> {
    let root = cache_entry.canonicalize().map_err(|_| FAILED)?;
    let mut files = BTreeSet::new();
    if pin.kind == "skill" {
        let name = pin
            .path
            .rsplit('/')
            .find(|name| !name.is_empty() && *name != ".")
            .unwrap_or(&pin.repo);
        package_tree(&root, &root, &format!("skills/{name}"), &mut files, budget)?;
        return Ok(files);
    }
    let mut declared = BTreeSet::new();
    for entry in walker(&root) {
        let entry = entry.map_err(|_| FAILED)?;
        budget.visit(0)?;
        let Some(info) = entry.file_type() else {
            return Err(FAILED);
        };
        if info.is_dir() {
            continue;
        }
        let source = entry.path();
        let relative = relative(&root, source)?;
        let path = relative
            .split_once('/')
            .filter(|(prefix, _)| {
                matches!(
                    *prefix,
                    ".claude" | ".cursor" | ".opencode" | ".agents" | ".grok" | ".omp"
                )
            })
            .map_or(relative.as_str(), |(_, tail)| tail);
        if matches!(
            relative.as_str(),
            ".omp-plugin/plugin.json"
                | ".codex-plugin/plugin.json"
                | ".cursor-plugin/plugin.json"
                | ".claude-plugin/plugin.json"
        ) {
            if let Some(source) = confined(&root, source) {
                let (data, _) = tree::read(
                    &root,
                    source.strip_prefix(&root).map_err(|_| FAILED)?,
                    MAX_BYTES,
                )
                .map_err(|_| FAILED)?;
                if data.len() > MAX_BYTES {
                    return Err(FAILED);
                }
                if let Some(value) = jsonc_parser::parse_to_ast(
                    std::str::from_utf8(&data).map_err(|_| FAILED)?,
                    &Default::default(),
                    &Default::default(),
                ).ok().and_then(|parsed| parsed.value).map(Value::from) {
                    for component in ["skills", "commands", "agents"] {
                        let nodes = value[component]
                            .as_array()
                            .map_or_else(|| std::slice::from_ref(&value[component]), Vec::as_slice);
                        declared.extend(nodes.iter().filter_map(Value::as_str).map(|name| {
                            (
                                component,
                                name.to_owned(),
                                value["name"].as_str().unwrap_or_default().to_owned(),
                            )
                        }));
                    }
                }
            }
        }
        if !path
            .split_once('/')
            .is_some_and(|(first, _)| matches!(first, "skills" | "agents" | "commands"))
        {
            continue;
        }
        if let Some(source) = confined(&root, source) {
            if info.is_symlink() && source.is_dir() {
                package_tree(&root, &source, path, &mut files, budget)?;
            } else if source.is_file() {
                files.insert((
                    path.into(),
                    source.strip_prefix(&root).map_err(|_| FAILED)?.into(),
                ));
            }
        }
    }
    for (component, source, plugin_name) in declared {
        let source = source.replace('\\', "/");
        if Path::new(&source).is_absolute() || source.split('/').any(|part| part == "..") {
            continue;
        }
        for source in declared_sources(&root, &source, budget)? {
            if component != "skills" || source.join("SKILL.md").is_file() {
                let name = if source == root {
                    &plugin_name
                } else {
                    source
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                };
                let output = if component == "skills" || !source.is_dir() {
                    if name.is_empty() {
                        continue;
                    }
                    format!("{component}/{name}")
                } else {
                    component.into()
                };
                package_tree(&root, &source, &output, &mut files, budget)?;
            } else if source.is_dir() {
                for entry in fs::read_dir(source).map_err(|_| FAILED)? {
                    budget.visit(0)?;
                    let entry = entry.map_err(|_| FAILED)?;
                    let name = entry.file_name();
                    let name = name.to_str().ok_or(FAILED)?;
                    if let Some(skill) = confined(&root, &entry.path())
                        .filter(|skill| skill.join("SKILL.md").is_file())
                    {
                        package_tree(&root, &skill, &format!("skills/{name}"), &mut files, budget)?;
                    }
                }
            }
        }
    }
    Ok(files)
}

fn declared_sources(
    root: &Path,
    expression: &str,
    budget: &mut Budget,
) -> Result<Vec<PathBuf>, Failure> {
    if !expression.contains(['*', '?', '[']) {
        return Ok(confined(root, &root.join(expression)).into_iter().collect());
    }
    // filepath.Glob matches patterns a path component at a time.
    let expression = expression.trim_start_matches("./");
    let components = Path::new(expression).components().count();
    let mut matcher = ignore::gitignore::GitignoreBuilder::new(root);
    if matcher.add_line(None, &format!("/{expression}")).is_err() {
        return Ok(Vec::new());
    }
    let matcher = matcher.build().map_err(|_| FAILED)?;
    let mut matches = Vec::new();
    let inside = root.to_owned();
    for entry in walk(root)
        .follow_links(true)
        .max_depth(Some(components))
        .filter_entry(move |entry| confined(&inside, entry.path()).is_some())
        .build()
    {
        budget.visit(0)?;
        let Ok(entry) = entry else {
            continue;
        };
        if entry.depth() != components {
            continue;
        }
        if matcher
            .matched(
                entry.path(),
                entry.file_type().is_some_and(|kind| kind.is_dir()),
            )
            .is_ignore()
        {
            matches.extend(confined(root, entry.path()));
        }
    }
    Ok(matches)
}

fn confined(root: &Path, source: &Path) -> Option<PathBuf> {
    source
        .canonicalize()
        .ok()
        .filter(|resolved| resolved.starts_with(root))
}

fn package_tree(
    root: &Path,
    source: &Path,
    prefix: &str,
    files: &mut BTreeSet<(String, PathBuf)>,
    budget: &mut Budget,
) -> Result<(), Failure> {
    let inside = root.to_owned();
    for entry in walk(source)
        .follow_links(true)
        .max_depth(Some(32))
        .filter_entry(move |entry| {
            entry.file_name() != ".git" && confined(&inside, entry.path()).is_some()
        })
        .build()
    {
        budget.visit(0)?;
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.file_type().is_some_and(|info| info.is_file()) {
            continue;
        }
        let Some(real) = confined(root, entry.path()) else {
            continue;
        };
        let tail = relative(source, entry.path())?;
        let path = if tail.is_empty() {
            prefix.to_owned()
        } else {
            format!("{prefix}/{tail}")
        };
        files.insert((
            path,
            real.strip_prefix(root).map_err(|_| FAILED)?.to_owned(),
        ));
    }
    Ok(())
}

fn roots(
    checkout: &Path,
    prefix: &str,
    base: &str,
    kind: &'static str,
    items: &mut BTreeMap<String, Item>,
) -> Result<bool, Failure> {
    for parent in [prefix, base] {
        let meta = match checkout.join(parent).symlink_metadata() {
            Ok(info) => info,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(FAILED),
        };
        if meta.is_dir() {
            continue;
        }
        if parent == ".agents/skills" && meta.is_symlink() && skill_alias(checkout) {
            return Ok(false);
        }
        let mut item = Item::new(kind, parent.into(), parent.into());
        item.block("unsafe_root", parent, "");
        items.insert(item.id.clone(), item);
        return Ok(false);
    }
    Ok(true)
}

fn skill_alias(checkout: &Path) -> bool {
    let Ok(target) = fs::read_link(checkout.join(".agents/skills")) else {
        return false;
    };
    let link = checkout.join(".agents").join(target);
    normalize_path(&link).is_some_and(|path| path == checkout.join(".claude/skills"))
        && [".claude", ".claude/skills"].iter().all(|rel| {
            checkout
                .join(rel)
                .symlink_metadata()
                .is_ok_and(|info| info.is_dir())
        })
}

#[derive(Default)]
struct Budget {
    nodes: usize,
    bytes: usize,
}

impl Budget {
    fn visit(&mut self, bytes: usize) -> Result<(), Failure> {
        self.nodes += usize::from(bytes == 0);
        self.bytes += bytes;
        if self.nodes > 16384 || self.bytes > 32 * MAX_BYTES {
            return Err(FAILED);
        }
        Ok(())
    }
}

fn walk(root: &Path) -> ignore::WalkBuilder {
    let mut walk = ignore::WalkBuilder::new(root);
    walk.hidden(false)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b));
    walk
}

fn walker(root: &Path) -> ignore::Walk {
    walk(root).build()
}

fn scan(
    checkout: &Path,
    base: &str,
    component: &str,
    kind: &'static str,
    items: &mut BTreeMap<String, Item>,
    seen_files: &mut BTreeSet<String>,
    budget: &mut Budget,
) -> Result<(), Failure> {
    let root = checkout.join(base);
    if kind == "skill" {
        let mut entries = fs::read_dir(&root)
            .map_err(|_| FAILED)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| FAILED)?;
        entries.sort_by_key(fs::DirEntry::file_name);
        budget.visit(0)?;
        for entry in entries {
            budget.visit(0)?;
            let info = entry.file_type().map_err(|_| FAILED)?;
            let path = entry.path();
            let entrypoint = path.join("SKILL.md");
            if info.is_dir() {
                match entrypoint.symlink_metadata() {
                    Ok(_) => (),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    Err(_) => return Err(FAILED),
                }
            } else if !info.is_symlink() {
                continue;
            }
            let mut item = item_for(checkout, &root, &path, kind)?;
            collect(
                checkout,
                component,
                &path,
                &entrypoint,
                &mut item,
                seen_files,
                budget,
            )?;
            merge(items, item);
        }
        return Ok(());
    }
    for entry in walker(&root) {
        let entry = entry.map_err(|_| FAILED)?;
        budget.visit(0)?;
        if entry.depth() >= 32 {
            return Err(FAILED);
        }
        let Some(info) = entry.file_type() else {
            return Err(FAILED);
        };
        if info.is_dir()
            || (!info.is_symlink()
                && entry.path().extension().and_then(|ext| ext.to_str()) != Some("md"))
        {
            continue;
        }
        let mut item = item_for(checkout, &root, entry.path(), kind)?;
        collect(
            checkout,
            component,
            entry.path(),
            entry.path(),
            &mut item,
            seen_files,
            budget,
        )?;
        merge(items, item);
    }
    Ok(())
}

fn item_for(
    checkout: &Path,
    base: &Path,
    path: &Path,
    kind: &'static str,
) -> Result<Item, Failure> {
    let tail = relative(base, path)?;
    let name = if kind == "skill" {
        tail.as_str()
    } else {
        tail.strip_suffix(".md").unwrap_or(&tail)
    };
    Ok(Item::new(kind, name.into(), relative(checkout, path)?))
}

fn relative(root: &Path, path: &Path) -> Result<String, Failure> {
    let path = path
        .strip_prefix(root)
        .map_err(|_| FAILED)?
        .to_str()
        .ok_or(FAILED)?;
    Ok(path.replace(std::path::MAIN_SEPARATOR, "/"))
}

fn collect(
    checkout: &Path,
    component: &str,
    path: &Path,
    entrypoint: &Path,
    item: &mut Item,
    seen_files: &mut BTreeSet<String>,
    budget: &mut Budget,
) -> Result<(), Failure> {
    let source = item.paths[0].clone();
    let tail = source.splitn(3, '/').nth(2).ok_or(FAILED)?;
    let portable = format!("{component}/{tail}");
    let mut seen = BTreeMap::new();
    let mut remaining = MAX_BYTES;
    for entry in walker(path) {
        let entry = entry.map_err(|_| FAILED)?;
        budget.visit(0)?;
        let file = entry.path();
        let name = relative(checkout, file)?;
        let relative = relative(path, file)?;
        let destination = if relative.is_empty() {
            portable.clone()
        } else {
            format!("{portable}/{relative}")
        };
        if !tree::portable(&destination) {
            item.block("invalid_path", &name, "");
            continue;
        }
        if let Some(old) = seen
            .insert(destination.to_uppercase(), destination.clone())
            .filter(|old| old != &destination)
        {
            item.block("case_collision", &name, &old);
        }
        let info = entry.file_type().ok_or(FAILED)?;
        if info.is_dir() {
            continue;
        }
        if !info.is_file() {
            item.block("unsupported_file", &name, "");
            continue;
        }
        seen_files.insert(name.clone());
        if item.files.len() >= MAX_FILES || remaining == 0 {
            item.block("too_large", &name, "");
            continue;
        }
        let (data, executable) =
            tree::read(checkout, Path::new(&name), remaining).map_err(|_| FAILED)?;
        if data.len() > remaining {
            item.block("too_large", &name, "");
            continue;
        }
        remaining -= data.len();
        budget.visit(data.len())?;
        if file == entrypoint && !valid_entrypoint(item.kind, file, &data) {
            item.block("invalid_entrypoint", &name, "");
        }
        item.files.push(TreeFile {
            path: destination,
            data,
            executable,
        });
    }
    item.files.sort_by(|a, b| a.path.cmp(&b.path));
    references(item, &source, &portable);
    if item.blockers.is_empty() {
        item.content_hash = tree::digest(&item.files);
    }
    Ok(())
}

fn valid_entrypoint(kind: &str, file: &Path, data: &[u8]) -> bool {
    let stem = file
        .file_stem()
        .and_then(|p| p.to_str())
        .unwrap_or_default();
    let doc = matches!(
        stem,
        "README"
            | "CHANGELOG"
            | "LICENSE"
            | "LICENCE"
            | "NOTICE"
            | "CONTRIBUTING"
            | "SECURITY"
            | "CODE_OF_CONDUCT"
            | "AGENTS"
            | "CLAUDE"
            | "GEMINI"
    );
    let Ok(text) = std::str::from_utf8(data) else {
        return false;
    };
    // shortcut: validate the frontmatter boundary until the shared artifact renderer exposes YAML validation.
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    (kind == "skill" || !doc)
        && (lines.next() != Some("---") || lines.any(|line| matches!(line, "---" | "...")))
}

fn merge(items: &mut BTreeMap<String, Item>, mut item: Item) {
    if let Some(prior) = items.get_mut(&item.id) {
        prior.paths.extend(item.paths.iter().cloned());
        prior.blockers.append(&mut item.blockers);
        if prior.content_hash != item.content_hash {
            prior.block("divergent_mirrors", &item.paths[0], "");
            prior.content_hash.clear();
        }
    } else {
        items.insert(item.id.clone(), item);
    }
}

fn normalize_path(path: &Path) -> Option<std::path::PathBuf> {
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir if !out.pop() => return None,
            Component::ParentDir | Component::CurDir => (),
            part => out.push(part.as_os_str()),
        }
    }
    Some(out)
}

fn references(item: &mut Item, source: &str, portable: &str) {
    static CORE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"<!--\s*harness-core-link:\s*source\s*=\s*(.*?)\s*-->").unwrap()
    });
    let physical = |file: &TreeFile| {
        format!(
            "{source}{}",
            file.path.strip_prefix(portable).unwrap_or_default()
        )
    };
    let captured = item.files.iter().map(physical).collect::<BTreeSet<_>>();
    let mut outside = Vec::new();
    for file in &item.files {
        if !file.path.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        let name = physical(file);
        let text = String::from_utf8_lossy(&file.data);
        let mut visit = |target: &str, relative: &str, checkout_relative: bool| {
            let parent = if checkout_relative {
                Path::new("")
            } else {
                Path::new(&name).parent().unwrap_or(Path::new(""))
            };
            let location = normalize_path(&parent.join(relative));
            if Path::new(relative).is_absolute()
                || relative.contains('\\')
                || location
                    .as_deref()
                    .and_then(Path::to_str)
                    .is_none_or(|path| {
                        !captured.contains(&path.replace(std::path::MAIN_SEPARATOR, "/"))
                    })
            {
                outside.push((name.clone(), target.to_owned()));
            }
        };
        for caps in CORE.captures_iter(&text) {
            let target = caps[1].trim().trim_matches(['"', '\'']);
            if !target.is_empty() {
                visit(target, target, true);
            }
        }
        for event in Parser::new(&text) {
            if let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event {
                let target = dest_url.as_ref();
                if target.starts_with("//") || url::Url::parse(target).is_ok() {
                    continue;
                }
                let relative = target.split(['?', '#']).next().unwrap_or_default();
                if !relative.is_empty() {
                    let decoded =
                        percent_encoding::percent_decode_str(relative).decode_utf8_lossy();
                    visit(target, &decoded, false);
                }
            }
        }
    }
    for (name, target) in outside {
        item.block("outside_reference", &name, &target);
    }
}

fn ignored_files(checkout: &Path, files: &BTreeSet<String>) -> Result<BTreeSet<String>, Failure> {
    if files.is_empty() || checkout::definition(checkout).0.is_none() {
        return Ok(BTreeSet::new());
    }
    use std::{
        io::{Seek, Write},
        process::Stdio,
    };
    let mut input = tempfile::tempfile().map_err(|_| FAILED)?;
    for file in files {
        input
            .write_all(file.as_bytes())
            .and_then(|_| input.write_all(&[0]))
            .map_err(|_| FAILED)?;
    }
    input.rewind().map_err(|_| FAILED)?;
    let output = checkout::git_probe(
        checkout,
        &["check-ignore", "--stdin", "-z"],
        None,
        Stdio::from(input),
    )
    .ok_or(FAILED)?;
    if output.code == Some(1) {
        return Ok(BTreeSet::new());
    }
    let names = std::str::from_utf8(output.success().map_err(|_| FAILED)?).map_err(|_| FAILED)?;
    Ok(names.split_terminator('\0').map(str::to_owned).collect())
}

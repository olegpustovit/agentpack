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

fn walker(root: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .build()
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

use super::super::{fsops, io_error, list_files, rejected, required_document, Error, Handle};
use super::MANIFESTS;
use globset::GlobBuilder;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(in crate::pm::frozen::unix) struct Listing {
    pub paths: Vec<PathBuf>,
    pub links: BTreeSet<PathBuf>,
}

pub(in crate::pm::frozen::unix) fn list(pm: &mut Handle, root: &Path) -> Result<Listing, Error> {
    match list_files(pm, root) {
        Ok(paths) => {
            return Ok(Listing {
                paths,
                links: BTreeSet::new(),
            });
        }
        Err(Error::Unsupported(_)) => (),
        Err(error) => return Err(error),
    }
    let mut paths = Vec::new();
    let mut links = BTreeSet::new();
    for entry in ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .follow_links(false)
        .build()
    {
        let entry =
            entry.map_err(|error| rejected(format!("list package {}: {error}", root.display())))?;
        let kind = entry
            .file_type()
            .ok_or_else(|| rejected("unknown package file type"))?;
        if kind.is_dir() {
            continue;
        }
        if !kind.is_file() && !kind.is_symlink() {
            return Err(super::super::unsupported("nonregular package file"));
        }
        let path = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| rejected("invalid package listing"))?;
        if path.to_str().is_none() || (!cfg!(windows) && fsops::slash(path).contains('\\')) {
            return Err(super::super::unsupported("invalid package filename"));
        }
        if kind.is_symlink() {
            links.insert(PathBuf::from(fsops::slash(path).as_ref()));
        }
        paths.push(PathBuf::from(fsops::slash(path).as_ref()));
    }
    paths.sort_by(|left, right| {
        left.as_os_str()
            .as_encoded_bytes()
            .cmp(right.as_os_str().as_encoded_bytes())
    });
    Ok(Listing { paths, links })
}

pub(in crate::pm::frozen::unix) fn local_files(
    pm: &mut Handle,
    root: &Path,
) -> Result<Vec<PathBuf>, Error> {
    let Listing { mut paths, links } = list(pm, root)?;
    paths.retain(|path| !links.contains(path));
    Ok(paths)
}

pub(super) const COMPONENTS: [&str; 4] = ["skills", "commands", "agents", "rules"];

pub(in crate::pm::frozen::unix) struct File {
    pub source: PathBuf,
    pub output: PathBuf,
}

fn plan(pm: &mut Handle, root: &Path, files: &[PathBuf], module: &str) -> Result<Vec<File>, Error> {
    let root = root.canonicalize().map_err(|error| io_error(root, error))?;
    let mut output = Vec::new();
    let mut seen = BTreeSet::new();
    for &manifest in MANIFESTS.iter().rev() {
        if !files.iter().any(|file| file == Path::new(manifest)) {
            continue;
        }
        let bytes = required_document(&root.join(manifest))?;
        let text =
            std::str::from_utf8(&bytes).map_err(|_| rejected("plugin manifest is not UTF-8"))?;
        let parsed: Value = jsonc_parser::cst::CstRootNode::parse(text, &Default::default())
            .ok()
            .and_then(|document| document.to_serde_value())
            .unwrap_or_default();
        for component in COMPONENTS {
            let declaration = &parsed[component];
            let entries = declaration
                .as_array()
                .map_or_else(|| std::slice::from_ref(declaration), Vec::as_slice);
            for entry in entries {
                let Some(reference) = entry.as_str().filter(|path| !path.trim().is_empty()) else {
                    if entry.is_object() || entry.is_array() {
                        eprintln!(
                            "warning: {module}: skipping {manifest} {component}: definitions written inline in the manifest are not staged, only paths"
                        );
                    }
                    continue;
                };
                let candidates = match resolve(&root, files, reference) {
                    Ok(paths) => paths,
                    Err(reason) => {
                        eprintln!("warning: {module}: skipping {manifest} {component}: {reason}");
                        continue;
                    }
                };
                for candidate in candidates {
                    let mut add = |source: &Path, relative: PathBuf| {
                        let source = source
                            .strip_prefix(&root)
                            .expect("verified package path")
                            .to_owned();
                        if relative != source && seen.insert((relative.clone(), source.clone())) {
                            output.push(File {
                                source,
                                output: relative,
                            });
                        }
                    };
                    let prefix = Path::new(component);
                    if !candidate.is_dir() {
                        if component != "skills" && candidate.is_file() {
                            add(&candidate, prefix.join(candidate.file_name().unwrap()));
                        }
                        continue;
                    }
                    if component != "skills" {
                        append_tree(pm, &root, &candidate, prefix, &mut add)?;
                    } else if candidate.join("SKILL.md").is_file() {
                        let name = if candidate == root {
                            parsed["name"].as_str().filter(|name| valid_name(name))
                        } else {
                            candidate.file_name().and_then(|name| name.to_str())
                        };
                        if let Some(name) = name {
                            append_tree(pm, &root, &candidate, &prefix.join(name), &mut add)?;
                        }
                    } else {
                        let mut children = fs::read_dir(&candidate)
                            .map_err(|error| io_error(&candidate, error))?
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(|error| io_error(&candidate, error))?;
                        children.sort_by_key(|child| child.file_name());
                        for child in children {
                            let Ok(path) = child.path().canonicalize() else {
                                continue;
                            };
                            if path.starts_with(&root) && path.join("SKILL.md").is_file() {
                                append_tree(
                                    pm,
                                    &root,
                                    &path,
                                    &prefix.join(child.file_name()),
                                    &mut add,
                                )?;
                            }
                        }
                    }
                }
            }
        }
    }
    output.sort_by(|left, right| {
        left.output
            .as_os_str()
            .as_encoded_bytes()
            .cmp(right.output.as_os_str().as_encoded_bytes())
    });
    Ok(output)
}

pub(in crate::pm::frozen::unix) fn package_files(
    pm: &mut Handle,
    root: &Path,
    module: &str,
    plugin: bool,
) -> Result<Vec<File>, Error> {
    project(pm, root, module, plugin, false).map(|(files, _)| files)
}

pub(in crate::pm::frozen::unix) fn stage_overlay(
    pm: &mut Handle,
    root: &Path,
    module: &str,
    plugin: bool,
) -> Result<(Vec<PathBuf>, BTreeSet<PathBuf>), Error> {
    let (files, raw_rules) = project(pm, root, module, plugin, true)?;
    let mut outputs = BTreeSet::new();
    let mut native = Vec::new();
    for file in files {
        let canonical = component_path(&file.output);
        if canonical != file.output
            && ["skills", "commands", "agents"]
                .iter()
                .any(|kind| canonical.starts_with(kind))
        {
            native.push(File {
                output: canonical.to_owned(),
                source: file.output,
            });
        } else {
            outputs.insert(file.output);
        }
    }
    // Go visits native prefixes before the corresponding top-level components.
    native.retain(|file| !outputs.contains(&file.output));
    materialize(root, &native, &BTreeSet::new())?;
    outputs.extend(native.into_iter().map(|file| file.output));
    let mut outputs: Vec<_> = outputs.into_iter().collect();
    outputs.sort_by(|left, right| {
        left.as_os_str()
            .as_encoded_bytes()
            .cmp(right.as_os_str().as_encoded_bytes())
    });
    Ok((outputs, raw_rules))
}

fn project(
    pm: &mut Handle,
    root: &Path,
    module: &str,
    plugin: bool,
    staging: bool,
) -> Result<(Vec<File>, BTreeSet<PathBuf>), Error> {
    let Listing { paths, links } = list(pm, root)?;
    let mut regular = Vec::new();
    let mut raw_rules = BTreeSet::new();
    let mut projected = Vec::new();
    if !links.is_empty() {
        let canonical = root.canonicalize().map_err(|error| io_error(root, error))?;
        for path in &links {
            if !plugin || in_component(path) {
                follow(
                    &canonical,
                    &canonical.join(path),
                    path,
                    &mut Vec::new(),
                    &mut |source, output| {
                        projected.push(File {
                            source: source.strip_prefix(&canonical).unwrap().to_owned(),
                            output,
                        });
                    },
                )?;
            }
        }
    }
    if plugin {
        projected.extend(plan(pm, root, &paths, module)?);
    }
    if staging {
        materialize(root, &projected, &links)?;
    }
    for path in paths.into_iter().filter(|path| !links.contains(path)) {
        if staging && path.starts_with("rules") {
            raw_rules.insert(path.clone());
        }
        regular.push(File {
            output: path.clone(),
            source: path,
        });
    }
    let mut known = BTreeSet::new();
    regular.extend(
        projected
            .into_iter()
            .filter(|file| known.insert((file.source.clone(), file.output.clone()))),
    );
    regular.sort_by(|left, right| {
        left.output
            .as_os_str()
            .as_encoded_bytes()
            .cmp(right.output.as_os_str().as_encoded_bytes())
    });
    Ok((regular, raw_rules))
}

pub(in crate::pm::frozen::unix) fn component_path(path: &Path) -> &Path {
    match path.iter().next().and_then(|part| part.to_str()) {
        Some(first @ (".agents" | ".claude" | ".cursor" | ".opencode" | ".grok" | ".omp")) => {
            path.strip_prefix(first).unwrap()
        }
        _ => path,
    }
}

fn in_component(path: &Path) -> bool {
    let path = component_path(path);
    path.components().count() > 1
        && path
            .iter()
            .next()
            .and_then(|part| part.to_str())
            .is_some_and(|part| COMPONENTS.contains(&part))
}

fn append_tree(
    pm: &mut Handle,
    package: &Path,
    root: &Path,
    output: &Path,
    add: &mut impl FnMut(&Path, PathBuf),
) -> Result<(), Error> {
    let Listing { paths, links } = list(pm, root)?;
    for path in paths {
        let source = root.join(&path);
        let relative = output.join(&path);
        if links.contains(&path) {
            follow(package, &source, &relative, &mut Vec::new(), add)?;
        } else {
            add(&source, relative);
        }
    }
    Ok(())
}

fn follow(
    root: &Path,
    source: &Path,
    output: &Path,
    parents: &mut Vec<PathBuf>,
    add: &mut impl FnMut(&Path, PathBuf),
) -> Result<(), Error> {
    let Ok(source) = source.canonicalize() else {
        return Ok(());
    };
    if !source.starts_with(root) || parents.len() >= 32 || parents.contains(&source) {
        return Ok(());
    }
    let metadata = source
        .symlink_metadata()
        .map_err(|error| io_error(&source, error))?;
    if metadata.is_file() {
        add(&source, output.to_owned());
    } else if metadata.is_dir() {
        parents.push(source.clone());
        let children = fs::read_dir(&source).map_err(|error| io_error(&source, error))?;
        for child in children {
            let child = child.map_err(|error| io_error(&source, error))?;
            if child.file_name() != ".git" {
                follow(
                    root,
                    &child.path(),
                    &output.join(child.file_name()),
                    parents,
                    add,
                )?;
            }
        }
        parents.pop();
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', '\0'])
}

fn resolve(root: &Path, files: &[PathBuf], reference: &str) -> Result<Vec<PathBuf>, String> {
    let path = reference.replace('\\', "/");
    if path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return Err(format!("path {reference:?} leaves the package"));
    }
    let mut resolved = Vec::new();
    if path.contains(['*', '?', '[']) {
        let pattern = path.trim_start_matches("./");
        let glob = GlobBuilder::new(pattern)
            .literal_separator(true)
            .backslash_escape(false)
            .build()
            .map_err(|error| error.to_string())?
            .compile_matcher();
        let depth = pattern.split('/').count();
        let candidates: BTreeSet<_> = files
            .iter()
            .flat_map(|file| file.ancestors())
            .filter(|candidate| candidate.components().count() == depth && glob.is_match(candidate))
            .collect();
        for candidate in candidates {
            if let Ok(path) = root.join(candidate).canonicalize() {
                if path.starts_with(root) {
                    resolved.push(path);
                }
            }
        }
    } else {
        let canonical = root
            .join(&path)
            .canonicalize()
            .map_err(|_| format!("path {reference:?} cannot be resolved"))?;
        if !canonical.starts_with(root) {
            return Err(format!("path {reference:?} resolves outside the package"));
        }
        resolved.push(canonical);
    }
    if resolved.is_empty() {
        return Err(format!(
            "the pattern {reference:?} matches nothing in the package"
        ));
    }
    Ok(resolved)
}

fn materialize(root: &Path, files: &[File], links: &BTreeSet<PathBuf>) -> Result<(), Error> {
    if files.is_empty() && links.is_empty() {
        return Ok(());
    }
    let projected =
        tempfile::tempdir_in(root.parent().unwrap()).map_err(|error| io_error(root, error))?;
    for (index, file) in files.iter().enumerate() {
        let source = root.join(&file.source);
        let output = projected.path().join(index.to_string());
        fs::copy(&source, &output).map_err(|error| io_error(&source, error))?;
    }
    for link in links {
        let path = root.join(link);
        fs::remove_file(&path).map_err(|error| io_error(&path, error))?;
    }
    for (index, file) in files.iter().enumerate() {
        let output = root.join(&file.output);
        let parent = output.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        fs::rename(projected.path().join(index.to_string()), &output)
            .map_err(|error| io_error(&output, error))?;
    }
    Ok(())
}

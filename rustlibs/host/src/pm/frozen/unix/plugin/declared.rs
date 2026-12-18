use super::super::{Error, Handle, io_error, list_files, rejected, required_document};
use super::MANIFESTS;
use globset::GlobBuilder;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(super) const COMPONENTS: [&str; 4] = ["skills", "commands", "agents", "rules"];

pub(in crate::pm::frozen::unix) struct File {
    pub source: PathBuf,
    pub output: PathBuf,
}

pub(in crate::pm::frozen::unix) fn plan(
    pm: &mut Handle,
    root: &Path,
    files: &[PathBuf],
    module: &str,
) -> Result<Vec<File>, Error> {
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
                        append_tree(pm, &candidate, prefix, &mut add)?;
                    } else if candidate.join("SKILL.md").is_file() {
                        let name = if candidate == root {
                            parsed["name"].as_str().filter(|name| valid_name(name))
                        } else {
                            candidate.file_name().and_then(|name| name.to_str())
                        };
                        if let Some(name) = name {
                            append_tree(pm, &candidate, &prefix.join(name), &mut add)?;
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
                                append_tree(pm, &path, &prefix.join(child.file_name()), &mut add)?;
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
    let files = list_files(pm, root)?;
    let references = if plugin {
        plan(pm, root, &files, module)?
    } else {
        Vec::new()
    };
    let mut files: Vec<_> = files
        .into_iter()
        .map(|path| File {
            output: path.clone(),
            source: path,
        })
        .chain(references)
        .collect();
    files.sort_by(|left, right| {
        left.output
            .as_os_str()
            .as_encoded_bytes()
            .cmp(right.output.as_os_str().as_encoded_bytes())
    });
    Ok(files)
}

fn append_tree(
    pm: &mut Handle,
    root: &Path,
    output: &Path,
    add: &mut impl FnMut(&Path, PathBuf),
) -> Result<(), Error> {
    for path in list_files(pm, root)? {
        let source = root.join(&path);
        if source
            .symlink_metadata()
            .map_err(|error| io_error(&source, error))?
            .is_file()
        {
            add(&source, output.join(path));
        }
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

pub(super) fn materialize(root: &Path, files: &[File]) -> Result<(), Error> {
    if files.is_empty() {
        return Ok(());
    }
    let projected =
        tempfile::tempdir_in(root.parent().unwrap()).map_err(|error| io_error(root, error))?;
    for (index, file) in files.iter().enumerate() {
        let source = root.join(&file.source);
        let output = projected.path().join(index.to_string());
        fs::copy(&source, &output).map_err(|error| io_error(&source, error))?;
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

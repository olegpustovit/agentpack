use super::{Failure, Invocation, Path, PathBuf, Roots, fs, io, io_detail, read};

#[cfg(unix)]
mod apply;
use jsonc_parser::{
    ParseOptions,
    cst::{CstObject, CstRootNode},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Component,
};
use toml_edit::{Document, TableLike};

const EJECT: &str = ".agentpack/eject";
const JOURNAL: &str = ".agentpack/eject/manifest.json";
const BEGIN: &str = "<!-- agentpack:eject:begin -->";
const END: &str = "<!-- agentpack:eject:end -->";

#[derive(Default, Deserialize, serde::Serialize)]
#[serde(default)]
struct Manifest {
    version: u32,
    mode: String,
    targets: Vec<String>,
    files: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    json_keys: Vec<Key>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    json_entries: Vec<Entry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    toml_keys: Vec<Key>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    blocks: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    created: Vec<String>,
}

#[derive(Deserialize, serde::Serialize)]
struct Key {
    file: String,
    path: Vec<String>,
}

#[derive(Deserialize, serde::Serialize)]
struct Entry {
    #[serde(flatten)]
    key: Key,
    value: Value,
}

pub(super) fn run(inv: &Invocation, args: &[&str], roots: &Roots) -> Result<(), Failure> {
    // Ejected files belong to the repository; global packages never do.
    let _ignore = crate::launch::global::ignore();
    if inv.flag("remove") != "true" {
        #[cfg(unix)]
        return apply::run(inv, args, roots);
        #[cfg(not(unix))]
        return Err(Failure::command(
            2,
            "eject is not available in the Rust host yet",
        ));
    }
    if !args.is_empty() {
        return Err("eject --remove takes no agent names; it removes the whole last eject".into());
    }
    let removed = remove(&roots.workspace)?;
    if inv.global("quiet") != "true" {
        println!("Removed the eject: {removed} file(s) and every setting it added.");
    }
    Ok(())
}

fn read_manifest(workspace: &Path) -> Result<Option<Manifest>, String> {
    let path = project_file(workspace, JOURNAL)?;
    let Some(journal) = read(&path)? else {
        return Ok(None);
    };
    let manifest: Manifest = serde_json::from_str(&journal)
        .map_err(|error| format!("parse {JOURNAL}: {error}"))?;
    if manifest.version != 1 {
        return Err(format!(
            "unsupported eject manifest version {}",
            manifest.version
        ));
    }
    Ok(Some(manifest))
}

fn remove(workspace: &Path) -> Result<usize, String> {
    let manifest = read_manifest(workspace)?
        .ok_or("nothing to remove: .agentpack/eject/manifest.json has no manifest")?;
    let files = manifest
        .files
        .iter()
        .flatten()
        .map(|name| project_file(workspace, name))
        .collect::<Result<Vec<_>, _>>()?;
    let mut created = BTreeSet::new();
    for name in &manifest.created {
        created.insert(project_file(workspace, name)?);
    }
    let mut replacements = BTreeMap::<PathBuf, String>::new();
    for entry in manifest.json_entries.iter().rev() {
        edit(workspace, &mut replacements, &entry.key.file, |text| {
            json_remove(text, &entry.key.path, Some(&entry.value))
        })?;
    }
    for key in manifest.json_keys.iter().rev() {
        edit(workspace, &mut replacements, &key.file, |text| {
            json_remove(text, &key.path, None)
        })?;
    }
    for key in manifest.toml_keys.iter().rev() {
        edit(workspace, &mut replacements, &key.file, |text| {
            let mut document = Document::parse(text)
                .map_err(|error| error.message().to_owned())?
                .into_mut();
            remove_toml_key(document.as_table_mut(), &key.path);
            Ok(document.to_string())
        })?;
    }
    for name in &manifest.blocks {
        edit(workspace, &mut replacements, name, |text| {
            Ok(remove_block(text))
        })?;
    }
    for (path, text) in &replacements {
        if !files.contains(path) && !(created.contains(path) && empty(path, text)) {
            replace(path, text)
                .map_err(|error| format!("write {}: {}", path.display(), io_detail(&error)))?;
        }
    }
    let mut removed = files.len();
    for file in files {
        remove_file(workspace, &file)?;
    }
    for file in created {
        let text = if let Some(text) = replacements.get(&file) {
            Some(text.clone())
        } else {
            read(&file)?
        };
        if text.is_some_and(|text| empty(&file, &text)) && remove_file(workspace, &file)? {
            removed += 1;
        }
    }
    let dir = workspace.join(EJECT);
    fs::remove_dir_all(&dir)
        .map_err(|error| format!("remove {}: {}", dir.display(), io_detail(&error)))?;
    prune(workspace, dir.parent());
    Ok(removed)
}

fn project_file(root: &Path, name: &str) -> Result<PathBuf, String> {
    let normalized = name.replace('\\', "/");
    let relative = Path::new(&normalized);
    let allowed = matches!(
        normalized.as_str(),
        ".agentpack/eject/manifest.json"
            | ".mcp.json"
            | "AGENTS.md"
            | ".claude/settings.json"
            | ".cursor/mcp.json"
            | ".cursor/hooks.json"
            | ".codex/config.toml"
            | ".codex/hooks.json"
    ) || [
        ".claude/skills/",
        ".claude/commands/",
        ".claude/agents/",
        ".claude/rules/",
        ".cursor/skills/",
        ".cursor/commands/",
        ".cursor/agents/",
        ".cursor/rules/",
        ".codex/agents/",
        ".agents/skills/",
        ".agents/plugins/agentpack-bundle/",
    ]
    .iter()
    .any(|prefix| normalized.starts_with(prefix));
    let parts: Vec<_> = relative.components().collect();
    if !allowed
        || name.contains([':', '\0'])
        || parts
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(format!("invalid eject manifest path {name:?}"));
    }
    let mut path = root.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        path.push(part.as_os_str());
        let file = index + 1 == parts.len();
        match path.symlink_metadata() {
            Ok(info) if (file && info.is_file()) || (!file && info.is_dir()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Ok(_) => return Err(format!("invalid eject manifest path {}", path.display())),
            Err(error) => return Err(format!("inspect {}: {}", path.display(), io_detail(&error))),
        }
    }
    Ok(path)
}

fn edit(
    workspace: &Path,
    edits: &mut BTreeMap<PathBuf, String>,
    file: &str,
    transform: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    let path = project_file(workspace, file)?;
    let original = match edits.get(&path) {
        Some(text) => Some(text.clone()),
        None => read(&path)?,
    };
    if let Some(text) = original {
        let result =
            transform(&text).map_err(|error| format!("edit {}: {error}", path.display()))?;
        if result != text {
            edits.insert(path, result);
        }
    }
    Ok(())
}

fn json_remove(text: &str, keys: &[String], wanted: Option<&Value>) -> Result<String, String> {
    let root =
        CstRootNode::parse(text, &ParseOptions::default()).map_err(|error| error.to_string())?;
    if let Some(object) = root.object_value() {
        prune_json(object, keys, wanted);
    } else if root.value().is_some() {
        return Err("expected a JSON object".into());
    }
    Ok(root.to_string())
}

fn prune_json(object: CstObject, keys: &[String], wanted: Option<&Value>) -> bool {
    let Some((key, nested)) = keys.split_first() else {
        return false;
    };
    let Some(prop) = object.get(key) else {
        return false;
    };
    if !nested.is_empty() {
        if let Some(child) = prop.value().and_then(|value| value.as_object()) {
            if prune_json(child.clone(), nested, wanted) && child.properties().is_empty() {
                prop.remove();
            }
        }
    } else if let Some(wanted) = wanted {
        if let Some(list) = prop.value().and_then(|value| value.as_array()) {
            let entries = list.elements();
            if let Some(entry) = entries
                .iter()
                .rev()
                .find(|value| value.to_serde_value().as_ref() == Some(wanted))
            {
                if entries.len() == 1 {
                    prop.remove();
                } else {
                    entry.clone().remove();
                }
            }
        }
    } else {
        prop.remove();
    }
    true
}

fn remove_toml_key(table: &mut dyn TableLike, keys: &[String]) {
    let Some((key, nested)) = keys.split_first() else {
        return;
    };
    if nested.is_empty() {
        table.remove(key);
    } else if let Some(child) = table
        .get_mut(key)
        .and_then(|value| value.as_table_like_mut())
    {
        remove_toml_key(child, nested);
        if child.is_empty() {
            table.remove(key);
        }
    }
}

fn remove_block(text: &str) -> String {
    let Some((before, after)) = text
        .split_once(BEGIN)
        .and_then(|(before, rest)| rest.split_once(END).map(|(_, after)| (before, after)))
    else {
        return text.to_owned();
    };
    let before = before.trim_end_matches('\n');
    let after = after.trim_start_matches('\n');
    let separator = match (before.is_empty(), after.is_empty()) {
        (true, _) => "",
        (false, true) => "\n",
        (false, false) => "\n\n",
    };
    format!("{before}{separator}{after}")
}

fn empty(path: &Path, text: &str) -> bool {
    text.trim().is_empty()
        || match path.extension().and_then(|ext| ext.to_str()) {
            Some("json") => CstRootNode::parse(text, &ParseOptions::default())
                .ok()
                .and_then(|doc| doc.object_value())
                .is_some_and(|object| object.properties().is_empty()),
            Some("toml") => Document::parse(text).is_ok_and(|doc| doc.as_table().is_empty()),
            _ => false,
        }
}

fn remove_file(root: &Path, file: &Path) -> Result<bool, String> {
    match fs::remove_file(file) {
        Ok(()) => {
            prune(root, file.parent());
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("remove {}: {}", file.display(), io_detail(&error))),
    }
}

fn replace(path: &Path, text: &str) -> io::Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| io::Error::other("eject file has no parent"))?,
    )?;
    temporary
        .as_file()
        .set_permissions(fs::metadata(path)?.permissions())?;
    temporary.write_all(text.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn prune(root: &Path, mut parent: Option<&Path>) {
    while let Some(dir) = parent.filter(|dir| *dir != root) {
        if fs::remove_dir(dir).is_err() {
            break;
        }
        parent = dir.parent();
    }
}

use super::{
    list_files, render_skill_file, required_document, stage_member, unsupported, Error, Handle,
};
use serde_json::{Map, Value};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub(super) const MANIFESTS: [&str; 4] = [
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".omp-plugin/plugin.json",
];

// shortcut: stage the regular-file Claude package overlay, defer other plugin components until their planners move.
pub(super) fn stage(
    pm: &mut Handle,
    snapshot: &Path,
    output: &Path,
    module: &str,
) -> Result<usize, Error> {
    let files = list_files(pm, snapshot)?;
    let mut members = BTreeSet::new();
    let mut skills = Vec::new();
    for path in &files {
        let relative = path.to_str().unwrap();
        if MANIFESTS.contains(&relative) {
            check_manifest(&snapshot.join(path), relative, module)?;
            continue;
        }
        let mut parts = relative.split('/');
        let first = parts.next().unwrap();
        let second = parts.next();
        match (first, second) {
            ("skills" | "core" | "examples" | "utils" | "matchers", Some(member)) => {
                members.insert(PathBuf::from(first).join(member));
                if first == "skills" && parts.next() == Some("SKILL.md") && parts.next().is_none() {
                    skills.push(path);
                }
            }
            ("hooks" | "commands" | "agents" | "rules", Some(_))
            | ("hooks.json" | ".mcp.json" | "mcp.json" | ".lsp.json", None)
            | (
                ".claude" | ".cursor" | ".opencode" | ".agents" | ".grok" | ".omp",
                Some("skills" | "commands" | "agents" | "rules"),
            ) => {
                return Err(unsupported(format!(
                    "plugin component {relative} in {module}"
                )));
            }
            _ => {}
        }
    }
    for skill in &skills {
        render_skill_file(&snapshot.join(skill), module)?;
    }
    for member in members {
        stage_member(&snapshot.join(&member), &output.join(&member))?;
    }
    Ok(skills.len())
}

fn check_manifest(path: &Path, relative: &str, module: &str) -> Result<(), Error> {
    let fields = serde_json::from_slice::<Map<String, Value>>(&required_document(path)?)
        .map_err(|_| unsupported(format!("plugin manifest {relative} in {module}")))?;
    for field in fields.keys() {
        if !matches!(
            field.as_str(),
            "name"
                | "description"
                | "displayName"
                | "version"
                | "author"
                | "homepage"
                | "repository"
                | "license"
                | "keywords"
        ) {
            return Err(unsupported(format!(
                "plugin manifest field {field} in {module}"
            )));
        }
    }
    Ok(())
}

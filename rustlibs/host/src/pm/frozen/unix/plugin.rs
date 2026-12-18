mod extras;
pub(crate) mod named;
mod rules;

use super::{
    io_error, list_files, render_markdown_file, required_document, stage_member, unsupported,
    Error, Handle, Selection,
};
use serde_json::{Map, Value};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub(super) const MANIFESTS: [&str; 4] = [
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".omp-plugin/plugin.json",
];

pub(super) enum Layout<'a> {
    Target(&'a str),
    Mode,
}

// shortcut: enable native package components for each layout as its planners move.
pub(super) fn stage(
    pm: &mut Handle,
    snapshot: &Path,
    output: &Path,
    module: &str,
    layout: Layout<'_>,
    selection: &Selection,
    code_mcp: bool,
    default_hooks: bool,
) -> Result<usize, Error> {
    let files = list_files(pm, snapshot)?;
    let mut members = BTreeSet::new();
    let mut artifacts = Vec::new();
    let mut named_files = Vec::new();
    let mut skills = BTreeSet::new();
    let mut rule_files = Vec::new();
    for path in &files {
        let relative = path.to_str().unwrap();
        if MANIFESTS.contains(&relative) {
            check_manifest_fields(&snapshot.join(path), relative, module, code_mcp, default_hooks)?;
            continue;
        }
        if !selection.package(module, relative) {
            let path = snapshot.join(path);
            fs::remove_file(&path).map_err(|error| io_error(&path, error))?;
            continue;
        }
        let mut parts = relative.split('/');
        let first = parts.next().unwrap();
        let second = parts.next();
        match (first, second) {
            ("rules", Some(_)) => rule_files.push(path.as_path()),
            ("hooks", Some(member)) if default_hooks && member != "_packages" => {
                if member != "hooks.json" || !output.join("hooks/hooks.json").exists() {
                    members.insert(PathBuf::from(first).join(member));
                }
            }
            (".claude" | ".cursor" | ".opencode" | ".agents" | ".grok" | ".omp", Some("rules"))
                if parts.next().is_some() => rule_files.push(path.as_path()),
            (
                "core" | "examples" | "utils" | "matchers"
                | "assets" | "scripts" | "tools" | "prompts" | "extensions",
                Some(_),
            ) if matches!(layout, Layout::Mode | Layout::Target("codex" | "opencode" | "agy" | "grok" | "omp")) => {
                return Err(unsupported(format!("target-specific plugin component {relative} in {module}")));
            }
            ("commands" | "agents", Some(_)) => named_files.push(path),
            (
                "skills" | "core" | "examples" | "utils"
                | "matchers",
                Some(member),
            ) => {
                members.insert(PathBuf::from(first).join(member));
                if first == "skills" && parts.next() == Some("SKILL.md") && parts.next().is_none() {
                    skills.insert(member.to_owned());
                    artifacts.push(path);
                }
            }
            (".mcp.json" | "mcp.json", None) if code_mcp => (),
            ("hooks.json", None) if default_hooks && snapshot.join(".codex-plugin/plugin.json").is_file() => (),
            ("hooks", Some(_))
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
    if let Layout::Target(target) = layout {
        for path in artifacts {
            let folder = path.parent().unwrap().file_name().unwrap().to_str().unwrap();
            let path = snapshot.join(path);
            render_markdown_file(target, &path, &path, folder)?;
        }
    }
    let rule_skills = match layout {
        Layout::Target(target) => rules::project(snapshot, output, module, target, &rule_files, &skills)?,
        Layout::Mode => {
            use crate::launch::staging::{MODE_RULES, TARGETS};
            let mut count = 0;
            for (target, _) in TARGETS {
                let overlay = output.join(MODE_RULES).join(target);
                let projected = rules::project(snapshot, &overlay, module, target, &rule_files, &skills)?;
                count = count.max(projected);
            }
            count
        }
    };
    for member in members {
        stage_member(&snapshot.join(&member), &output.join(&member))?;
    }
    match layout {
        Layout::Mode => {
            for path in named_files {
                stage_member(&snapshot.join(path), &output.join(path))?;
            }
        }
        Layout::Target(target) => {
            let mut codex = (target == "codex" && !named_files.is_empty())
                .then(|| crate::libraries::load_pinned("harness_codex")?.allocate())
                .transpose()?;
            if !named_files.is_empty() {
                let projected = tempfile::tempdir_in(snapshot.parent().unwrap())
                    .map_err(|error| io_error(snapshot, error))?;
                project_named(snapshot, projected.path(), named_files, target, codex.as_mut())?;
                let members: BTreeSet<PathBuf> = list_files(pm, projected.path())?
                    .into_iter()
                    .map(|path| path.components().take(2).collect())
                    .collect();
                for member in members {
                    stage_member(&projected.path().join(&member), &output.join(&member))?;
                }
            }
        }
    }
    Ok(skills.len() + rule_skills)
}

pub(crate) fn stage_named(
    overlay: &Path,
    output: &Path,
    files: &[PathBuf],
    target: &str,
    codex: Option<&mut Handle>,
) -> Result<(), String> {
    let (skills, named): (Vec<_>, Vec<_>) = files.iter().partition(|path| path.starts_with("skills"));
    for path in skills {
        let folder = path.parent().unwrap().file_name().unwrap().to_str().unwrap();
        render_markdown_file(target, &overlay.join(path), &output.join(path), folder)
            .map_err(super::super::launch_error)?;
    }
    project_named(overlay, output, named, target, codex).map_err(super::super::launch_error)
}

fn project_named<'a>(
    source: &Path,
    output: &Path,
    paths: impl IntoIterator<Item = &'a PathBuf>,
    target: &str,
    mut codex: Option<&mut Handle>,
) -> Result<(), Error> {
    let mut flattened = BTreeSet::new();
    let mut written_agents = BTreeSet::new();
    for path in paths {
        let filename = path.file_name().unwrap().to_str().unwrap();
        let component = path.iter().next().unwrap().to_str().unwrap();
        let input = source.join(path);
        if named_artifact(filename) {
            let metadata = input.symlink_metadata().map_err(|error| io_error(&input, error))?;
            let executable = metadata.permissions().mode() & 0o111 != 0;
            let bytes = required_document(&input)?;
            let artifacts = named::render(target, path, &bytes, executable, true, codex.as_deref_mut())
                .map_err(unsupported)?;
            for mut file in artifacts.files {
                if component == "agents" && file.path.starts_with("agents") && file.path.file_name() == path.file_name() {
                    if file.path != *path && !flattened.insert(file.path.clone()) {
                        file.path = path.clone();
                    }
                    if !written_agents.insert(file.path.clone()) {
                        let destination = output.join(&file.path);
                        fs::remove_file(&destination).map_err(|error| io_error(&destination, error))?;
                    }
                }
                named::write(output, file)?;
            }
        } else if named::raw_tree(target, component) {
            let destination = output.join(path);
            let parent = destination.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            fs::hard_link(&input, &destination).map_err(|error| io_error(&destination, error))?;
        }
    }
    Ok(())
}

pub(super) fn named_artifact(name: &str) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    (extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("mdc"))
        && !matches!(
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
        )
}

pub(super) fn check_manifest_fields(path: &Path, relative: &str, module: &str, mode_mcp: bool, native_hooks: bool) -> Result<(), Error> {
    let fields = serde_json::from_slice::<Map<String, Value>>(&required_document(path)?)
        .map_err(|_| unsupported(format!("plugin manifest {relative} in {module}")))?;
    for field in fields.keys() {
        if mode_mcp && field == "mcpServers" || native_hooks && field == "hooks"
        {
            continue;
        }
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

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
            check_manifest_fields(&snapshot.join(path), relative, module, matches!(layout, Layout::Mode))?;
            continue;
        }
        if matches!(layout, Layout::Mode) && matches!(relative, ".mcp.json" | "mcp.json") {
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
            ("rules", Some(_)) if matches!(layout, Layout::Target("cursor")) => {
                return Err(unsupported(format!("Cursor rule projection in {module}")));
            }
            (
                "rules" | "core" | "examples" | "utils" | "matchers"
                | "assets" | "scripts" | "tools" | "prompts" | "extensions",
                Some(_),
            ) if matches!(layout, Layout::Mode | Layout::Target("codex" | "opencode" | "agy" | "grok" | "omp")) => {
                return Err(unsupported(format!("target-specific plugin component {relative} in {module}")));
            }
            ("commands" | "agents", Some(_)) => named_files.push(path),
            (
                "skills" | "rules" | "core" | "examples" | "utils"
                | "matchers",
                Some(member),
            ) => {
                members.insert(PathBuf::from(first).join(member));
                if first == "skills" && parts.next() == Some("SKILL.md") && parts.next().is_none() {
                    skills.insert(member.to_owned());
                    artifacts.push(path);
                }
                if first == "rules" && named_artifact(path.file_name().unwrap().to_str().unwrap()) {
                    rule_files.push(path.as_path());
                }
            }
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
    rules::project(snapshot, module, rule_files, &mut skills, &mut members)?;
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
            for path in named_files {
                project_named(snapshot, output, path, target, codex.as_mut())?;
            }
        }
    }
    Ok(skills.len())
}

pub(crate) fn stage_named(
    overlay: &Path,
    output: &Path,
    files: &[PathBuf],
    target: &str,
    codex: Option<&mut Handle>,
) -> Result<(), String> {
    let mut codex = codex;
    for path in files {
        if path.starts_with("skills") {
            let folder = path.parent().unwrap().file_name().unwrap().to_str().unwrap();
            render_markdown_file(target, &overlay.join(path), &output.join(path), folder)
                .map_err(super::super::launch_error)?;
        } else {
            project_named(overlay, output, path, target, codex.as_deref_mut())
                .map_err(super::super::launch_error)?;
        }
    }
    Ok(())
}

fn project_named(
    source: &Path,
    output: &Path,
    path: &Path,
    target: &str,
    codex: Option<&mut Handle>,
) -> Result<(), Error> {
    let filename = path.file_name().unwrap().to_str().unwrap();
    let component = path.iter().next().unwrap().to_str().unwrap();
    let source = source.join(path);
    if named_artifact(filename) {
        let metadata = source.symlink_metadata().map_err(|error| io_error(&source, error))?;
        let executable = metadata.permissions().mode() & 0o111 != 0;
        let bytes = required_document(&source)?;
        for file in named::render(target, path, &bytes, executable, true, codex).map_err(unsupported)?.files {
            named::write(output, file)?;
        }
    } else if named::raw_tree(target, component) {
        let destination = output.join(path);
        let parent = destination.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        fs::hard_link(&source, &destination).map_err(|error| io_error(&destination, error))?;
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

pub(super) fn check_manifest(path: &Path, relative: &str, module: &str) -> Result<(), Error> {
    check_manifest_fields(path, relative, module, false)
}

fn check_manifest_fields(path: &Path, relative: &str, module: &str, mode_mcp: bool) -> Result<(), Error> {
    let fields = serde_json::from_slice::<Map<String, Value>>(&required_document(path)?)
        .map_err(|_| unsupported(format!("plugin manifest {relative} in {module}")))?;
    for field in fields.keys() {
        if mode_mcp && field == "mcpServers" { continue; }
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

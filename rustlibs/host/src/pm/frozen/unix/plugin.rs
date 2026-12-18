mod rules;

use super::{
    io_error, list_files, render_markdown_file, required_document, stage_member, unsupported,
    Error, Handle, MarkdownKind,
};
use serde_json::{Map, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(super) const MANIFESTS: [&str; 4] = [
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".omp-plugin/plugin.json",
];

pub(super) enum Layout {
    Claude,
    Cursor,
    Skills,
    Mode,
}

// shortcut: enable native package components for each layout as its planners move.
pub(super) fn stage(
    pm: &mut Handle,
    snapshot: &Path,
    output: &Path,
    module: &str,
    layout: Layout,
) -> Result<usize, Error> {
    let files = list_files(pm, snapshot)?;
    let mut members = BTreeSet::new();
    let mut artifacts = Vec::new();
    let mut agents = Vec::new();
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
        let mut parts = relative.split('/');
        let first = parts.next().unwrap();
        let second = parts.next();
        match (first, second) {
            ("rules", Some(_)) if matches!(layout, Layout::Cursor) => {
                return Err(unsupported(format!("Cursor rule projection in {module}")));
            }
            (
                "commands" | "agents" | "rules" | "core" | "examples" | "utils" | "matchers"
                | "assets" | "scripts" | "tools" | "prompts" | "extensions",
                Some(_),
            ) if matches!(layout, Layout::Skills | Layout::Mode) => {
                return Err(unsupported(format!("target-specific plugin component {relative} in {module}")));
            }
            (
                "skills" | "commands" | "agents" | "rules" | "core" | "examples" | "utils"
                | "matchers",
                Some(member),
            ) => {
                members.insert(PathBuf::from(first).join(member));
                if first == "skills" && parts.next() == Some("SKILL.md") && parts.next().is_none() {
                    skills.insert(member.to_owned());
                    artifacts.push((path, MarkdownKind::Skill));
                }
                if first == "commands"
                    && named_artifact(path.file_name().unwrap().to_str().unwrap())
                {
                    artifacts.push((path, MarkdownKind::Command));
                }
                if first == "agents" && named_artifact(path.file_name().unwrap().to_str().unwrap())
                {
                    agents.push(path.as_path());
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
    for (path, kind) in artifacts {
        let path = snapshot.join(path);
        render_markdown_file(&path, &path, module, kind)?;
    }
    if !agents.is_empty() {
        render_agents(snapshot, module, agents, &mut members)?;
    }
    rules::project(snapshot, module, rule_files, &mut skills, &mut members)?;
    for member in members {
        stage_member(&snapshot.join(&member), &output.join(&member))?;
    }
    Ok(skills.len())
}

fn render_agents(
    snapshot: &Path,
    module: &str,
    agents: Vec<&Path>,
    members: &mut BTreeSet<PathBuf>,
) -> Result<(), Error> {
    let parent = snapshot.parent().unwrap();
    let rendered = tempfile::tempdir_in(parent).map_err(|error| io_error(parent, error))?;
    let mut flattened = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    // Keep source bytes intact until every projection has read them. Go applies renders in bytewise source order.
    for source in agents {
        let filename = source.file_name().unwrap();
        let flat = Path::new("agents").join(filename);
        let relative = if source != flat && flattened.insert(filename) {
            members.insert(flat.clone());
            flat
        } else {
            source.to_path_buf()
        };
        let target = rendered.path().join(&relative);
        let parent = target.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        render_markdown_file(&snapshot.join(source), &target, module, MarkdownKind::Agent)?;
        outputs.insert(relative);
    }
    for relative in outputs {
        // A rendered artifact may replace its own package's raw support file.
        let target = snapshot.join(&relative);
        fs::rename(rendered.path().join(relative), &target)
            .map_err(|error| io_error(&target, error))?;
    }
    Ok(())
}

fn named_artifact(name: &str) -> bool {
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

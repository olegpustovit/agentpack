pub(super) mod files;
mod extras;
pub mod named;
pub(super) mod rules;

use super::{
    fsops, io_error, list_files, render_markdown_file, required_document, stage_member, unsupported,
    Error, Handle,
};
use crate::launch::staging::HarnessLibraries;
use std::{
    collections::BTreeSet,
    fs,
    io,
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
    code_mcp: bool,
    default_hooks: bool,
    yields: bool,
    guidance: &mut rules::Guidance,
    harnesses: &mut HarnessLibraries,
) -> Result<usize, Error> {
    let (files, raw_rules) = files::stage_overlay(pm, snapshot, module, true)?;
    let mut members = BTreeSet::new();
    let mut artifacts = Vec::new();
    let mut projected_files = Vec::new();
    let mut skills = BTreeSet::new();
    let mut support = Vec::new();
    for path in &files {
        let relative = path.to_str().unwrap();
        if MANIFESTS.contains(&relative) {
            check_manifest_fields(&snapshot.join(path), relative, module, code_mcp, default_hooks)?;
            continue;
        }
        let mut parts = relative.split('/');
        let first = parts.next().unwrap();
        let second = parts.next();
        match (first, second) {
            ("rules" | "agents" | "commands", Some(_)) => projected_files.push(path),
            ("hooks", Some(_)) if default_hooks && matches!(layout, Layout::Target("agy" | "opencode" | "codex" | super::MANAGED)) => (),
            ("hooks", Some(member)) if default_hooks && member != "_packages" => {
                if member != "hooks.json" || !output.join("hooks/hooks.json").exists() {
                    members.insert(PathBuf::from(first).join(member));
                }
            }
            (".claude" | ".cursor" | ".opencode" | ".agents" | ".grok" | ".omp", Some("rules" | "agents" | "commands"))
                if parts.next().is_some() => projected_files.push(path),
            (
                category @ ("core" | "examples" | "utils" | "matchers"
                | "assets" | "scripts" | "tools"),
                Some(_),
            ) => support.push((category, path.as_path())),
            (
                "skills",
                Some(member),
            ) => {
                members.insert(PathBuf::from(first).join(member));
                if first == "skills" && parts.next() == Some("SKILL.md") && parts.next().is_none() {
                    skills.insert(member.to_owned());
                    artifacts.push(path);
                }
            }
            (".mcp.json" | "mcp.json", None) if code_mcp => (),
            (".lsp.json", None) if code_mcp => (),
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
    let render_support = |target: &str, output: &Path| -> Result<(), Error> {
        for &(category, relative) in &support {
            if raw_support(target, category) {
                let source = snapshot.join(relative);
                let info = source.symlink_metadata().map_err(|error| io_error(&source, error))?;
                if !info.is_file() {
                    continue;
                }
                let path = output.join(relative);
                if yields && super::exists(&path)? {
                    continue;
                }
                let parent = path.parent().unwrap();
                fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
                let mut input = fs::File::open(&source).map_err(|error| io_error(&source, error))?;
                let mode = fsops::stage_file_mode(&source, &info).map_err(|error| io_error(&source, error))?;
                let mut file = fsops::create_file(&path, mode, true).map_err(|error| io_error(&path, error))?;
                io::copy(&mut input, &mut file).map_err(|error| io_error(&path, error))?;
                #[cfg(windows)]
                fsops::set_mode(&path, mode).map_err(|error| io_error(&path, error))?;
            }
        }
        Ok(())
    };
    let full_mode = matches!(layout, Layout::Mode);
    let mut render = |target: &str, output: &Path, guidance: Option<&mut rules::Guidance>| -> Result<usize, Error> {
        render_support(target, output)?;
        if projected_files.is_empty() {
            return Ok(0);
        }
        let projected = tempfile::tempdir_in(snapshot.parent().unwrap())
            .map_err(|error| io_error(snapshot, error))?;
        let converted = project_artifacts(
            snapshot, projected.path(), module, target, &projected_files, &raw_rules, skills.clone(), guidance, harnesses,
        )?;
        let members: BTreeSet<PathBuf> = list_files(pm, projected.path())?
            .into_iter()
            .map(|path| {
                if path.starts_with("rules") || full_mode && !path.starts_with("skills") {
                    path
                } else {
                    path.components().take(2).collect()
                }
            })
            .collect();
        for member in members {
            stage_member(&projected.path().join(&member), &output.join(&member), yields)?;
        }
        Ok(converted)
    };
    let converted = match layout {
        Layout::Target(target) => render(target, output, Some(guidance))?,
        Layout::Mode => {
            use crate::launch::{registry::HARNESSES, staging::MODE_ARTIFACTS};
            let mut count = 0;
            for harness in &HARNESSES {
                let target = harness.target();
                let output = output.join(MODE_ARTIFACTS).join(target);
                count = count.max(render(target, &output, (target == "claude").then_some(&mut *guidance))?);
            }
            count
        }
    };
    for member in members {
        stage_member(&snapshot.join(&member), &output.join(&member), yields)?;
    }
    Ok(skills.len() + converted)
}

fn raw_support(target: &str, category: &str) -> bool {
    let claude = matches!(category, "core" | "examples" | "utils" | "matchers");
    let cursor = matches!(category, "assets" | "scripts");
    match target {
        "claude" | "grok" => claude,
        "cursor" => cursor,
        "omp" => claude || cursor || category == "tools",
        _ => false,
    }
}

pub(crate) fn stage_mode_skills(
    overlay: &Path,
    output: &Path,
    skills: &[PathBuf],
    target: &str,
) -> Result<(), String> {
    for path in skills {
        let folder = path.parent().unwrap().file_name().unwrap().to_str().unwrap();
        render_markdown_file(target, &overlay.join(path), &output.join(path), folder)
            .map_err(super::super::launch_error)?;
    }
    Ok(())
}

fn project_artifacts(
    source: &Path,
    output: &Path,
    module: &str,
    target: &str,
    paths: &[&PathBuf],
    raw_rules: &BTreeSet<PathBuf>,
    mut reserved_skills: BTreeSet<String>,
    mut guidance: Option<&mut rules::Guidance>,
    harnesses: &mut HarnessLibraries,
) -> Result<usize, Error> {
    let mut flattened = BTreeSet::new();
    let mut written = BTreeSet::new();
    let mut rule_skills = 0;
    for &path in paths {
        let relative = files::component_path(path);
        let filename = relative.file_name().unwrap().to_str().unwrap();
        let component = relative.iter().next().unwrap().to_str().unwrap();
        let input = source.join(path);
        if component == "rules" {
            let before = reserved_skills.len();
            rules::stage(source, output, module, target, path, raw_rules.contains(path), &mut reserved_skills, guidance.as_deref_mut(), harnesses)?;
            rule_skills += reserved_skills.len() - before;
        } else if named_artifact(filename) {
            let metadata = input.symlink_metadata().map_err(|error| io_error(&input, error))?;
            let executable = fsops::executable(&input, &metadata).map_err(|error| io_error(&input, error))?;
            let bytes = required_document(&input)?;
            let codex = (target == "codex" && component == "agents")
                .then(|| harnesses.load("codex")).transpose()?;
            let artifacts = named::render(target, relative, &bytes, executable, true, codex, Some(&mut reserved_skills))
                .map_err(unsupported)?;
            for mut file in artifacts.files {
                let kind = if component == "agents" { "agent" } else { "command" };
                warn_skill_rename(module, target, kind, relative.file_stem().unwrap().to_str().unwrap(), &file.path);
                if component == "agents" && file.path.starts_with("agents")
                    && file.path.file_name() == relative.file_name()
                    && file.path != relative && !flattened.insert(file.path.clone())
                {
                    file.path = relative.to_owned();
                }
                if !written.insert(file.path.clone()) {
                    let destination = output.join(&file.path);
                    fs::remove_file(&destination).map_err(|error| io_error(&destination, error))?;
                }
                named::write(output, file)?;
            }
        } else if path == relative && named::raw_tree(target, component) {
            let destination = output.join(relative);
            let parent = destination.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            fs::hard_link(&input, &destination).map_err(|error| io_error(&destination, error))?;
        }
    }
    Ok(rule_skills)
}

fn warn_skill_rename(module: &str, target: &str, kind: &str, stem: &str, path: &Path) {
    if let Some(folder) = path.strip_prefix("skills").ok().and_then(Path::parent)
        .and_then(Path::to_str).filter(|folder| *folder != stem)
    {
        eprintln!("warning: {module}: {target} stages {kind}s as skills and the skill name {stem} is taken; {kind} {stem} is staged as skill {folder}");
    }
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
    let document = crate::cli::definition::document::parse_jsonc(&required_document(path)?);
    let fields = document.as_ref().and_then(serde_json::Value::as_object)
        .ok_or_else(|| unsupported(format!("plugin manifest {relative} in {module}")))?;
    for field in fields.keys() {
        if files::COMPONENTS.contains(&field.as_str())
            || mode_mcp && matches!(field.as_str(), "mcpServers" | "lspServers")
            || native_hooks && field == "hooks"
        {
            continue;
        }
        // Go decoded manifests into known fields and ignored the rest (Codex "interface", icons,
        // categories); only fields that change staging are refused here.
        if matches!(field.as_str(), "hooks" | "mcpServers" | "lspServers") {
            return Err(unsupported(format!(
                "plugin manifest field {field} in {module}"
            )));
        }
    }
    Ok(())
}

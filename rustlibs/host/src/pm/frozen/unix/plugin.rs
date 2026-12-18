pub(super) mod named;
pub(super) mod rules;

use super::{
    io_error, list_files, render_markdown_file, required_document, stage_member, unsupported,
    Error, Handle, MarkdownKind,
};
use serde_json::{Map, Value};
use std::{
    collections::BTreeSet,
    fs,
    io,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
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
    Target(&'static str),
    Mode,
}

// shortcut: enable native package components for each layout as its planners move.
pub(super) fn stage(
    pm: &mut Handle,
    snapshot: &Path,
    output: &Path,
    module: &str,
    layout: Layout,
    code_mcp: bool,
    default_hooks: bool,
    guidance: &mut rules::Guidance,
) -> Result<usize, Error> {
    let files = list_files(pm, snapshot)?;
    let mut members = BTreeSet::new();
    let mut artifacts = Vec::new();
    let mut names = Vec::new();
    let mut skills = BTreeSet::new();
    let mut rule_files = Vec::new();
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
            ("rules", Some(_)) => rule_files.push(path.as_path()),
            ("hooks", Some(_)) if default_hooks && matches!(layout, Layout::Target("agy" | "opencode" | "codex")) => (),
            ("hooks", Some(member)) if default_hooks && member != "_packages" => {
                if member != "hooks.json" || !output.join("hooks/hooks.json").exists() {
                    members.insert(PathBuf::from(first).join(member));
                }
            }
            (".claude" | ".cursor" | ".opencode" | ".agents" | ".grok" | ".omp", Some("rules"))
                if parts.next().is_some() => rule_files.push(path.as_path()),
            ("commands" | "agents", Some(_)) => names.push(path.as_path()),
            (
                category @ ("core" | "examples" | "utils" | "matchers"
                | "assets" | "scripts" | "tools"),
                Some(_),
            ) => {
                support.push((category, path.as_path()));
            }
            (
                "skills",
                Some(member),
            ) => {
                members.insert(PathBuf::from(first).join(member));
                if first == "skills" && parts.next() == Some("SKILL.md") && parts.next().is_none() {
                    skills.insert(member.to_owned());
                    artifacts.push((path, MarkdownKind::Skill));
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
    for (path, kind) in artifacts {
        let path = snapshot.join(path);
        render_markdown_file(&path, &path, module, kind)?;
    }
    let guidance_target = match layout {
        Layout::Target(target) => target,
        Layout::Mode | Layout::Claude => "claude",
    };
    let mut render_target = |target: &str, output: &Path| -> Result<usize, Error> {
        for &(category, relative) in &support {
            if raw_support(target, category) {
                let source = snapshot.join(relative);
                let info = source.symlink_metadata().map_err(|error| io_error(&source, error))?;
                if !info.is_file() {
                    continue;
                }
                let path = output.join(relative);
                let parent = path.parent().unwrap();
                fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
                let mut input = fs::File::open(&source).map_err(|error| io_error(&source, error))?;
                let mut file = fs::OpenOptions::new().write(true).create_new(true)
                    .mode(0o644 | info.permissions().mode() & 0o111)
                    .open(&path).map_err(|error| io_error(&path, error))?;
                io::copy(&mut input, &mut file).map_err(|error| io_error(&path, error))?;
            }
        }
        let mut skills = skills.clone();
        named::project(snapshot, output, module, target, &names, &mut skills)?;
        let guide = (target == guidance_target).then_some(&mut *guidance);
        let rules = rules::project(snapshot, output, module, target, &rule_files, &skills, guide)?;
        Ok(skills.len() + rules)
    };
    let staged = match layout {
        Layout::Claude => render_target("claude", output)?,
        Layout::Target(target) => render_target(target, output)?,
        Layout::Mode => {
            use crate::launch::staging::{MODE_ARTIFACTS, TARGETS};
            let mut count = 0;
            for (target, _) in TARGETS {
                let overlay = output.join(MODE_ARTIFACTS).join(target);
                let projected = render_target(target, &overlay)?;
                count = count.max(projected);
            }
            count
        }
    };
    for member in members {
        stage_member(&snapshot.join(&member), &output.join(&member))?;
    }
    Ok(staged)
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

pub(super) fn check_manifest_fields(
    path: &Path,
    relative: &str,
    module: &str,
    mode_mcp: bool,
    native_hooks: bool,
) -> Result<(), Error> {
    let fields = serde_json::from_slice::<Map<String, Value>>(&required_document(path)?)
        .map_err(|_| unsupported(format!("plugin manifest {relative} in {module}")))?;
    for field in fields.keys() {
        if mode_mcp && matches!(field.as_str(), "mcpServers" | "lspServers") || native_hooks && field == "hooks"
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

pub(super) mod declared;
mod extras;
pub(crate) mod named;
pub(super) mod rules;

use super::{
    io_error, list_files, render_markdown_file, required_document, stage_member, unsupported,
    Error, Handle,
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
    guidance: &mut rules::Guidance,
) -> Result<usize, Error> {
    let files = list_files(pm, snapshot)?;
    let raw_rules: BTreeSet<_> = files.iter().filter(|path| path.starts_with("rules")).cloned().collect();
    let declared = declared::plan(pm, snapshot, &files, module)?;
    declared::materialize(snapshot, &declared)?;
    let files: BTreeSet<_> = files.into_iter().chain(declared.into_iter().map(|file| file.output)).collect();
    let mut members = BTreeSet::new();
    let mut artifacts = Vec::new();
    let mut named_files = Vec::new();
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
            (
                category @ ("core" | "examples" | "utils" | "matchers"
                | "assets" | "scripts" | "tools"),
                Some(_),
            ) => support.push((category, path.as_path())),
            ("commands" | "agents", Some(_)) => named_files.push(path),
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
                let parent = path.parent().unwrap();
                fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
                let mut input = fs::File::open(&source).map_err(|error| io_error(&source, error))?;
                let mut file = fs::OpenOptions::new().write(true).create_new(true)
                    .mode(0o644 | info.permissions().mode() & 0o111)
                    .open(&path).map_err(|error| io_error(&path, error))?;
                io::copy(&mut input, &mut file).map_err(|error| io_error(&path, error))?;
            }
        }
        Ok(())
    };
    let rule_skills = match layout {
        Layout::Target(target) => {
            render_support(target, output)?;
            rules::project(snapshot, output, module, target, &rule_files, &raw_rules, &skills, Some(guidance))?
        }
        Layout::Mode => {
            use crate::launch::staging::{MODE_ARTIFACTS, TARGETS};
            let mut count = 0;
            for (target, _) in TARGETS {
                let output = output.join(MODE_ARTIFACTS).join(target);
                render_support(target, &output)?;
                let rules = rules::project(snapshot, &output, module, target, &rule_files, &raw_rules, &skills, (target == "claude").then_some(&mut *guidance))?;
                count = count.max(rules);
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
                project_named(snapshot, projected.path(), named_files, target, codex.as_mut(), skills.clone())?;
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
    let reserved = match fs::read_dir(output.join("skills")) {
        Ok(entries) => entries.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_, _>>().map_err(|error| error.to_string())?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeSet::new(),
        Err(error) => return Err(error.to_string()),
    };
    project_named(overlay, output, named, target, codex, reserved).map_err(super::super::launch_error)
}

fn project_named<'a>(
    source: &Path,
    output: &Path,
    paths: impl IntoIterator<Item = &'a PathBuf>,
    target: &str,
    mut codex: Option<&mut Handle>,
    mut reserved_skills: BTreeSet<String>,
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
            let artifacts = named::render(target, path, &bytes, executable, true, codex.as_deref_mut(), Some(&mut reserved_skills))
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
        if declared::COMPONENTS.contains(&field.as_str())
            || mode_mcp && matches!(field.as_str(), "mcpServers" | "lspServers")
            || native_hooks && field == "hooks"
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

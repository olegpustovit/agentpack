use super::{
    atomic, document, lock::Lock, no_args, quoted, Failure, Invocation, Path, Roots, Value,
    MANIFEST,
};
use serde::Deserialize;
use std::{collections::BTreeMap, fmt::Write};

#[derive(Deserialize)]
#[serde(default)]
struct Mode {
    base: String,
    enable: Vec<String>,
    disable: Vec<String>,
}

impl Default for Mode {
    fn default() -> Self {
        Self {
            base: "all".to_owned(),
            enable: Vec::new(),
            disable: Vec::new(),
        }
    }
}

pub(super) fn run(
    inv: &Invocation,
    args: &[&str],
    roots: &Roots,
    home: &Path,
    manifest: Option<String>,
    project: Option<Value>,
    lock: Option<&Lock>,
) -> Result<(), Failure> {
    let manifest = manifest.ok_or("agentpack.toml required for mode management")?;
    let project = project.as_ref().unwrap();
    let mut modes = load(project)?;
    let action = inv.command.name();
    let quiet = inv.global("quiet") == "true";
    let name = args.first().copied().unwrap_or_default();
    match action {
        "list" => {
            no_args(args, 1)?;
            modes.entry("default".into()).or_default();
            for (name, mode) in &modes {
                println!(
                    "{name}: base={}, enable={}, disable={}",
                    mode.base,
                    mode.enable.len(),
                    mode.disable.len()
                );
            }
            return Ok(());
        }
        "show" | "create" | "delete" if args.len() != 1 => {
            return Err(format!("mode {action} requires one name").into())
        }
        "enable" | "disable" if args.is_empty() => {
            return Err(format!("mode {action} requires a name").into())
        }
        "base" if args.len() != 2 => return Err("mode base requires a name and all|none".into()),
        _ => {}
    }
    let implicit = Mode::default();
    let selected = modes
        .get(name)
        .or_else(|| (name == "default").then_some(&implicit));
    if action == "show" {
        let mode = selected.ok_or_else(|| format!("unknown mode: {name}"))?;
        let quote_list = |items: &[String]| {
            items
                .iter()
                .map(|item| quoted(item))
                .collect::<Vec<_>>()
                .join(" ")
        };
        println!(
            "mode: {name}\nbase: {}\nenable: [{}]\ndisable: [{}]",
            mode.base,
            quote_list(&mode.enable),
            quote_list(&mode.disable)
        );
        return Ok(());
    }
    match action {
        "create" => {
            let canonical = mode_name(name)?;
            if modes.contains_key(canonical) {
                return Err(format!("mode already exists: {canonical}").into());
            }
            modes.insert(canonical.to_owned(), Mode::default());
        }
        "delete" => {
            if name == "default" {
                return Err("default is reserved and cannot be deleted".into());
            }
            if modes.remove(name).is_none() {
                return Err(format!("unknown mode: {name}").into());
            }
        }
        "base" | "enable" | "disable" => {
            if selected.is_none() {
                return Err(format!("unknown mode: {name}").into());
            }
            let name = mode_name(name)?;
            if action == "base" && !matches!(args[1], "all" | "none") {
                return Err(format!("invalid mode base {:?}", args[1]).into());
            }
            let selectors = if action == "base" {
                Vec::new()
            } else {
                args[1..]
                    .iter()
                    .map(|value| selector(value, project, lock, &roots.definition, home))
                    .collect::<Result<Vec<_>, _>>()?
            };
            if name == "default" {
                return Err("default is read-only".into());
            }
            let mode = modes.entry(name.to_owned()).or_default();
            if action == "base" {
                mode.base = args[1].to_owned();
            } else {
                let (allow, deny) = if action == "enable" {
                    (&mut mode.enable, &mut mode.disable)
                } else {
                    (&mut mode.disable, &mut mode.enable)
                };
                deny.retain(|sel| !selectors.contains(sel));
                allow.extend(selectors);
                for list in [allow, deny] {
                    list.sort_unstable();
                    list.dedup();
                }
            }
        }
        _ => unreachable!(),
    }
    atomic(
        &roots.definition.join(MANIFEST),
        &document::move_sections(&manifest, "modes", &render(&modes))?,
    )?;
    if !quiet {
        println!("Updated mode {}.", quoted(name));
    }
    Ok(())
}

fn mode_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("mode: mode name cannot be empty".into());
    }
    if name.bytes().any(|byte| matches!(byte, 9..=13 | b' ')) {
        return Err(format!(
            "mode: mode name cannot contain whitespace: {name:?}"
        ));
    }
    Ok(name)
}

fn load(project: &Value) -> Result<BTreeMap<String, Mode>, String> {
    document::table(&project["modes"])
        .map(|(key, value)| {
            serde_json::from_value(value.clone())
                .map(|mode| (key.to_owned(), mode))
                .map_err(|error| format!("mode {key:?}: {error}"))
        })
        .collect()
}

fn render(modes: &BTreeMap<String, Mode>) -> String {
    let mut text = String::new();
    for (name, mode) in modes {
        if !text.is_empty() {
            text.push('\n');
        }
        writeln!(
            &mut text,
            "[modes.{}]\nbase = {}",
            document::key(name),
            quoted(&mode.base)
        )
        .unwrap();
        for (key, values) in [("enable", &mode.enable), ("disable", &mode.disable)] {
            if !values.is_empty() {
                writeln!(
                    &mut text,
                    "{key} = {}",
                    document::array(values.iter().map(String::as_str))
                )
                .unwrap();
            }
        }
    }
    text
}

pub(super) fn remove_dependency(
    manifest: String,
    project: &Value,
    module: &str,
) -> Result<String, String> {
    let mut modes = load(project)?;
    for mode in modes.values_mut() {
        for selectors in [&mut mode.enable, &mut mode.disable] {
            selectors.retain(|selector| {
                !selector
                    .strip_prefix("package:")
                    .is_some_and(|id| id.trim() == module)
                    && !selector
                        .strip_prefix("package-path:")
                        .and_then(|value| value.split_once(':'))
                        .is_some_and(|(id, _)| id.trim() == module)
            });
        }
    }
    document::move_sections(&manifest, "modes", &render(&modes))
}

pub(crate) fn validate_selectors(
    project: &Value,
    lock: Option<&Lock>,
    workspace: &Path,
    home: &Path,
    mode: &str,
) -> Result<(), String> {
    let selected = &project["modes"][mode];
    for field in ["enable", "disable"] {
        for value in document::strings(&selected[field]) {
            selector(value, project, lock, workspace, home)?;
        }
    }
    Ok(())
}

pub(super) fn selector(
    raw: &str,
    project: &Value,
    lock: Option<&Lock>,
    workspace: &Path,
    home: &Path,
) -> Result<String, String> {
    let value = raw.trim();
    let (kind, target) = value.split_once(':').unwrap_or(("", ""));
    let mut target = target.trim();
    let is_file = |path: &Path| path.symlink_metadata().is_ok_and(|info| !info.is_dir());
    match kind {
        "package" | "package-path" => {
            let (module, rel) = if kind == "package-path" {
                let (module, path) = target.split_once(':').ok_or_else(|| {
                    format!(
                        "mode: invalid selector {value:?}: expected package-path:<module>:<path>"
                    )
                })?;
                (module.trim(), Some(normalize_relative_selector(path)?))
            } else {
                (target, None)
            };
            if module.is_empty() {
                return Err("mode: module selector cannot be empty".into());
            }
            let pkg = lock.and_then(|lock| lock.packages.iter().find(|p| p.module == module));
            if pkg.is_none() && project["dependencies"].get(module).is_none() {
                return Err(format!("mode: unknown package selector target: {module}"));
            }
            if let Some(rel) = rel {
                if !pkg.is_some_and(|p| {
                    super::package::valid_cache_key(&p.cache_key)
                        && is_file(&home.join("cache").join(&p.cache_key).join(&rel))
                }) {
                    return Err(format!(
                        "mode: unknown package path selector target: {module}:{rel}"
                    ));
                }
                return Ok(format!("{kind}:{module}:{rel}"));
            }
            target = module;
        }
        "mcp" => {
            if target.is_empty() {
                return Err(format!(
                    "mode: invalid selector {value:?}: MCP name cannot be empty"
                ));
            }
            if project["mcp"]["servers"].get(target).is_none()
                && !lock.is_some_and(|lock| {
                    super::mcp::entries(home, workspace, lock, project).contains_key(target)
                })
            {
                return Err(format!("mode: unknown MCP selector target: {target}"));
            }
        }
        ".agents" => {
            let rel = normalize_relative_selector(target)?;
            if !is_file(&workspace.join(".agents").join(&rel)) {
                return Err(format!("mode: unknown .agents selector target: {rel}"));
            }
            return Ok(format!("{kind}:{rel}"));
        }
        _ => {
            return Err(format!(
            "mode: invalid selector {value:?}: expected package:, package-path:, mcp:, or .agents:"
        ))
        }
    }
    Ok(format!("{kind}:{target}"))
}

pub(crate) fn normalize_relative_selector(value: &str) -> Result<String, String> {
    let slash = value.trim().replace('\\', "/");
    let mut parts = Vec::new();
    for part in slash.split('/').filter(|part| !matches!(*part, "" | ".")) {
        if part == ".." {
            return Err(format!(
                "mode: selector path cannot contain parent traversal: {value:?}"
            ));
        }
        if Path::new(part).is_absolute() || Path::new(part).has_root() {
            return Err(format!("mode: selector path must be relative: {value:?}"));
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err("mode: selector path cannot be empty".into());
    }
    Ok(parts.join("/"))
}

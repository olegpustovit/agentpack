use super::{
    atomic, document, lock::Lock, no_args, quoted, Failure, Invocation, Path, Roots, Value,
    MANIFEST,
};
use serde::Deserialize;
use std::{collections::BTreeMap, fmt::Write};

#[derive(Deserialize)]
#[serde(default)]
pub(crate) struct ModeDefinition {
    pub(crate) base: String,
    pub(crate) enable: Vec<String>,
    pub(crate) disable: Vec<String>,
}

impl Default for ModeDefinition {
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
    let implicit = ModeDefinition::default();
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
            modes.insert(canonical.to_owned(), ModeDefinition::default());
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
                    .map(|value| {
                        let selector = Selector::parse(value)?;
                        validate_selector(&selector, project, lock, &roots.definition, home)?;
                        Ok::<_, String>(selector.canonical())
                    })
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

fn load(project: &Value) -> Result<BTreeMap<String, ModeDefinition>, String> {
    document::table(&project["modes"])
        .map(|(key, value)| {
            serde_json::from_value(value.clone())
                .map(|mode| (key.to_owned(), mode))
                .map_err(|error| format!("mode {key:?}: {error}"))
        })
        .collect()
}

fn render(modes: &BTreeMap<String, ModeDefinition>) -> String {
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
            validate_selector(&Selector::parse(value)?, project, lock, workspace, home)?;
        }
    }
    Ok(())
}

pub(crate) enum Selector {
    Package(String, Option<String>),
    Mcp(String),
    Authored(String),
}

impl Selector {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let (kind, target) = raw.split_once(':').unwrap_or_default();
        let target = target.trim();
        match kind {
            "package" | "package-path" => {
                let (module, path) = if kind == "package-path" {
                    let (module, path) = target.split_once(':').ok_or_else(|| format!(
                        "mode: invalid selector {raw:?}: expected package-path:<module>:<path>"
                    ))?;
                    (module.trim(), Some(normalize_relative_selector(path)?))
                } else {
                    (target, None)
                };
                if module.is_empty() {
                    return Err("mode: module selector cannot be empty".into());
                }
                Ok(Self::Package(module.into(), path))
            }
            "mcp" if !target.is_empty() => Ok(Self::Mcp(target.into())),
            "mcp" => Err(format!("mode: invalid selector {raw:?}: MCP name cannot be empty")),
            ".agents" => Ok(Self::Authored(normalize_relative_selector(target)?)),
            _ => Err(format!(
                "mode: invalid selector {raw:?}: expected package:, package-path:, mcp:, or .agents:"
            )),
        }
    }

    fn canonical(&self) -> String {
        match self {
            Self::Package(module, Some(path)) => format!("package-path:{module}:{path}"),
            Self::Package(module, None) => format!("package:{module}"),
            Self::Mcp(name) => format!("mcp:{name}"),
            Self::Authored(path) => format!(".agents:{path}"),
        }
    }
}

pub(crate) struct Selection {
    all: bool,
    enabled: Vec<Selector>,
    disabled: Vec<Selector>,
}

impl Selection {
    pub(crate) fn new(mode: Option<&ModeDefinition>) -> Result<Self, String> {
        let parse = |values: &[String]| values.iter().map(|value| Selector::parse(value)).collect::<Result<Vec<_>, _>>();
        match mode {
            Some(mode) => {
                if !matches!(mode.base.as_str(), "all" | "none") {
                    return Err("invalid mode base".into());
                }
                Ok(Self { all: mode.base == "all", enabled: parse(&mode.enable)?, disabled: parse(&mode.disable)? })
            }
            None => Ok(Self { all: true, enabled: Vec::new(), disabled: Vec::new() }),
        }
    }

    pub(crate) fn selectors(&self) -> impl Iterator<Item = &Selector> {
        self.enabled.iter().chain(&self.disabled)
    }

    fn allows(&self, matches: impl Fn(&Selector) -> Option<usize>) -> bool {
        let enabled = self.enabled.iter().filter_map(&matches).max();
        let disabled = self.disabled.iter().filter_map(matches).max();
        if enabled.is_none() && disabled.is_none() { self.all } else { enabled > disabled }
    }

    pub(crate) fn package(&self, module: &str, path: &str) -> bool {
        self.allows(|selector| match selector {
            Selector::Package(name, None) if name == module => Some(1),
            Selector::Package(name, Some(prefix)) if name == module => specificity(prefix, path),
            _ => None,
        })
    }

    pub(crate) fn any_package(&self, module: &str) -> bool {
        self.package(module, "") || self.enabled.iter().any(|selector|
            matches!(selector, Selector::Package(name, Some(path)) if name == module && self.package(module, path)))
    }

    pub(crate) fn authored(&self, path: &str) -> bool {
        self.allows(|selector| match selector {
            Selector::Authored(prefix) => specificity(prefix, path),
            _ => None,
        })
    }

    pub(crate) fn mcp(&self, name: &str) -> bool {
        self.allows(|selector| matches!(selector, Selector::Mcp(selected) if selected == name).then_some(1))
    }

}

fn specificity(prefix: &str, path: &str) -> Option<usize> {
    (path == prefix || path.strip_prefix(prefix).is_some_and(|tail| tail.starts_with('/')))
        .then(|| 10 + prefix.split('/').count())
}

pub(super) fn validate_selector(selector: &Selector, project: &Value, lock: Option<&Lock>, workspace: &Path, home: &Path) -> Result<(), String> {
    let is_file = |path: &Path| path.symlink_metadata().is_ok_and(|info| !info.is_dir());
    match selector {
        Selector::Package(module, rel) => {
            let pkg = lock.and_then(|lock| lock.packages.iter().find(|p| p.module == *module));
            if pkg.is_none() && project["dependencies"].get(module).is_none() {
                // A global package, which may not load here.
                if crate::launch::global::names(home).modules.contains(module) {
                    return Ok(());
                }
                return Err(format!("mode: unknown package selector target: {module}"));
            }
            if let Some(rel) = rel {
                if !pkg.is_some_and(|p| super::package::valid_cache_key(&p.cache_key)
                    && is_file(&home.join("cache").join(&p.cache_key).join(rel))) {
                    return Err(format!("mode: unknown package path selector target: {module}:{rel}"));
                }
            }
        }
        Selector::Mcp(name) => {
            if project["mcp"]["servers"].get(name).is_none() && !lock.is_some_and(|lock|
                super::mcp::entries(home, workspace, lock, project).contains_key(name))
                && !crate::launch::global::names(home).servers.contains(name) {
                return Err(format!("mode: unknown MCP selector target: {name}"));
            }
        }
        Selector::Authored(path) => {
            if !is_file(&workspace.join(".agents").join(path)) {
                return Err(format!("mode: unknown .agents selector target: {path}"));
            }
        }
    }
    Ok(())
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

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn path_selectors_override_package_defaults_and_ties_disable() {
        let mode = ModeDefinition {
            base: "none".into(),
            enable: vec!["package-path:demo:skills/build/SKILL.md".into(), ".agents:commands/check.md".into(), "mcp:checks".into()],
            disable: vec!["package:demo".into(), "mcp:checks".into()],
        };
        let selected = Selection::new(Some(&mode)).unwrap();
        assert!(selected.any_package("demo"));
        assert!(selected.package("demo", "skills/build/SKILL.md"));
        assert!(!selected.package("demo", "skills/build/bin/run"));
        assert!(selected.authored("commands/check.md"));
        assert!(!selected.mcp("checks"));
    }
}

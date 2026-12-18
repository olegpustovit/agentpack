use super::plugin::{named, rules::project_rule};
use super::{
    Error, Handle, MarkdownKind, ModeSelection, authored, io_error, list_files, overlay, render_markdown,
    skill_folder, validate_cache_key, verify,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::Path};

mod mcp;
mod settings;

pub(crate) fn planned_artifacts(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
    manifest: &[u8],
    lock: &[u8],
    home: &Path,
    cache_ready: bool,
) -> Result<Option<(Vec<Value>, bool)>, String> {
    match plan(
        pm, definition, workspace, mode, target, manifest, lock, home, cache_ready,
    ) {
        Ok(plan) => Ok(Some(plan)),
        Err(Error::Unsupported(_)) => Ok(None),
        Err(error) => Err(super::super::launch_error(error)),
    }
}

fn plan(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
    manifest: &[u8],
    lock: &[u8],
    home: &Path,
    cache_ready: bool,
) -> Result<(Vec<Value>, bool), Error> {
    let manifest = super::decode_manifest(pm, manifest, definition)?;
    let lock = super::read_lock(pm, Some(lock))?;
    let selected = ModeSelection(manifest.modes.get(mode));
    let flags = overlay(pm, &lock)?;
    let mut packages: Vec<_> = lock.packages.iter().zip(flags).collect();
    packages.sort_by_key(|(package, _)| (package.kind.as_str(), package.cache_key.as_str()));
    let cache = home.join("cache");
    let mut plan = Vec::new();
    let mut pure = cache_ready;
    for (package, flags) in packages {
        if !cache_ready {
            let name = if package.kind == "skill" { skill_folder(package)? } else { package.name.clone() };
            plan.push(json!({"id":package.module,"kind":package.kind,"name":name,"module":package.module,
                "winner":"package","evidence":"declared","omitted":true,"reason":"locked cache unavailable",
                "properties":{"source_digest":package.content_hash}}));
            continue;
        }
        validate_cache_key(package)?;
        let source = cache.join(&package.cache_key);
        let flags = if package.kind == "skill" { flags & 3 } else { flags & 1 };
        let omission_for = |relative: &Path| {
            if !selected.allows_package_path(&package.module, relative) {
                Some("disabled by mode")
            } else if flags != 0 {
                Some("disabled by mode or lock")
            } else {
                None
            }
        };
        let root = rustix::fs::openat(
            rustix::fs::CWD,
            &source,
            super::directory_flags(),
            rustix::fs::Mode::empty(),
        )
        .map_err(|error| io_error(&source, error.into()))?;
        verify(pm, &source, &package.content_hash)?;
        let files = list_files(pm, &source)?;
        pure &= files.iter().all(|path| {
            let rel = path.to_str().unwrap();
            !path.starts_with("hooks") && !matches!(rel, "mcp.json" | ".mcp.json" | ".lsp.json" | "hooks.json")
                && (!super::plugin::MANIFESTS.contains(&rel)
                    || super::plugin::check_manifest_fields(&source.join(path), rel, &package.module, false, false).is_ok())
        });
        if package.kind == "skill" {
            let folder = skill_folder(package)?;
            let path = Path::new("SKILL.md");
            let mut input = super::open_package_file(&root, path)
                .map_err(|error| io_error(&source.join(path), error))?;
            let contents = super::read_artifact_file(&mut input, &source.join(path))?;
            add_skill(
                &mut plan,
                &package.module,
                &folder,
                "SKILL.md",
                &contents,
                omission_for(path),
                !target.is_empty(),
            )?;
        } else {
            let folder = if package.name.is_empty() {
                skill_folder(package)?
            } else {
                package.name.clone()
            };
            let mut plugin = json!({
                "id": package.module, "kind": "plugin", "name": folder, "module": package.module,
                "winner": "package", "evidence": "declared", "properties": {"source_digest": package.content_hash},
            });
            if flags & 1 != 0 {
                plugin["omitted"] = true.into();
                plugin["reason"] = "disabled by lock".into();
            }
            plan.push(plugin);
            if files.iter().any(|path| {
                !rule_source(path)
                        && path.components().next().is_some_and(|part| {
                            matches!(
                                part.as_os_str().to_str(),
                                Some(
                                    ".agents"
                                        | ".claude"
                                        | ".cursor"
                                        | ".grok"
                                        | ".omp"
                                        | ".opencode"
                                )
                            )
                        })
            }) {
                return Err(super::unsupported("plugin artifact projection"));
            }
            let mut skill_names: BTreeSet<_> = files
                .iter()
                .filter_map(|path| {
                    let path = path.strip_prefix("skills").ok()?;
                    (path.components().count() == 2 && path.ends_with("SKILL.md"))
                        .then(|| path.parent().unwrap().to_str().unwrap().to_owned())
                })
                .collect();
            let mut flattened = BTreeSet::new();
            for path in files
                .iter()
                .filter(|path| path.starts_with("commands") || path.starts_with("agents"))
            {
                let filename = path.file_name().unwrap().to_str().unwrap();
                if crate::launch::staging::rule::markdown_stem(filename).is_none() {
                    continue;
                }
                let mut input = super::open_package_file(&root, path)
                    .map_err(|error| io_error(&source.join(path), error))?;
                let contents = super::read_artifact_file(&mut input, &source.join(path))?;
                let Some(projection) = named::plan(path, &contents, &package.module, target, &mut skill_names, &mut flattened)? else {
                    continue;
                };
                let category = if path.starts_with("commands") { "command" } else { "agent" };
                let omission = omission_for(path);
                let kind = if omission.is_none() && projection.path.starts_with("skills") { "skill" } else { category };
                let mut record = json!({
                    "id":format!("{}:{}", package.module, path.display()), "kind":kind,
                    "name":projection.source_name, "module":package.module, "winner":"package", "evidence":"generated",
                    "properties":{"source_digest":digest(&contents),"source_kind":category},
                });
                if let Some(native) = &projection.codex_agent {
                    if selected.allows_package_path(&package.module, path) {
                        record["properties"]["additional_outputs"] = json!([native]);
                    }
                }
                add_artifact(
                    &mut plan,
                    record,
                    if target.is_empty() { "" } else { projection.path.to_str().unwrap() },
                    projection.rendered.as_bytes(),
                    omission,
                );
            }
            for path in files.iter().filter(|path| rule_source(path)) {
                let filename = path.file_name().unwrap().to_str().unwrap();
                let Some(stem) = crate::launch::staging::rule::markdown_stem(filename) else {
                    continue;
                };
                let mut input = super::open_package_file(&root, path)
                    .map_err(|error| io_error(&source.join(path), error))?;
                let contents = super::read_artifact_file(&mut input, &source.join(path))?;
                let text = std::str::from_utf8(&contents)
                    .map_err(|_| super::unsupported("invalid rule encoding"))?;
                let rule = project_rule(path, text, target, &mut skill_names, None).unwrap();
                let omission = omission_for(path);
                let converted = !target.is_empty() && rule.path.starts_with("skills") && omission.is_none();
                let name = if converted {
                    rule.path
                        .parent()
                        .unwrap()
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                } else {
                    stem
                };
                let mut record = json!({
                    "id":format!("{}:{}", package.module, path.display()),"kind":if converted { "skill" } else { "rule" },
                    "name":name,"module":package.module,"winner":"package","evidence":"generated",
                    "properties":{"source_digest":digest(&contents),"source_kind":"rule"},
                });
                if rule.loses_scope && converted {
                    record["properties"]["scope_preserved"] = false.into();
                }
                add_artifact(
                    &mut plan,
                    record,
                    if target.is_empty() { "" } else { rule.path.to_str().unwrap() },
                    rule.rendered.as_bytes(),
                    omission,
                );
            }
            for path in files.iter().filter(|path| {
                path.starts_with("skills")
                    && path.ends_with("SKILL.md")
                    && path.components().count() == 3
            }) {
                let mut input = super::open_package_file(&root, path)
                    .map_err(|error| io_error(&source.join(path), error))?;
                let contents = super::read_artifact_file(&mut input, &source.join(path))?;
                let folder = path
                    .components()
                    .nth(1)
                    .unwrap()
                    .as_os_str()
                    .to_str()
                    .unwrap();
                add_skill(
                    &mut plan,
                    &package.module,
                    folder,
                    path.to_str().unwrap(),
                    &contents,
                    omission_for(path),
                    !target.is_empty(),
                )?;
            }
        }
        verify(pm, &source, &package.content_hash)?;
    }
    let targets = match target {
        "" => &["claude", "codex"][..],
        "claude" | "codex" => std::slice::from_ref(&target),
        _ => &[],
    };
    for &target in targets {
        plan_authored(pm, &mut plan, workspace, target, target, selected)?;
    }
    for &target in targets {
        let trees = if target == "claude" {
            &["rules", "skills", "agents", "commands"][..]
        } else {
            &["skills", "agents", "commands"]
        };
        for tree in trees {
            plan_authored(pm, &mut plan, workspace, target, tree, selected)?;
        }
    }
    let authored_mcp = selected.allows_authored_path(Path::new("mcp.json")) && workspace.join(".agents/mcp.json").exists();
    let clean_mcp = !authored_mcp && lock.mcp_servers.is_empty()
        && manifest.mcp.as_ref().and_then(Value::as_object).is_none_or(|config| config.is_empty());
    let direct = if pure && target == "claude" && !clean_mcp {
        mcp::claude(workspace, &manifest, &lock, selected)?
    } else {
        None
    };
    if pure {
        settings::append(&mut plan, target, workspace, direct.as_ref())?;
    }
    Ok((plan, pure && (clean_mcp || direct.is_some())))
}

fn plan_authored(
    pm: &mut Handle,
    plan: &mut Vec<Value>,
    workspace: &Path,
    target: &str,
    directory: &str,
    selected: super::ModeSelection<'_>,
) -> Result<(), Error> {
    let source_root = workspace.join(".agents").join(directory);
    let Some(tree) = authored::Tree::read(pm, source_root.clone())? else {
        return Ok(());
    };
    let native = directory == target;
    let raw = native || target == "claude";
    let enabled = std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() != Some("0".as_ref());
    for source in &tree.files {
        let path = if native { source.clone() } else { Path::new(directory).join(source) };
        let selector = Path::new(directory).join(source);
        let filename = path.file_name().unwrap().to_str().unwrap();
        let skill = path.starts_with("skills") && path.components().count() == 3 && filename == "SKILL.md";
        let (kind, name) = if skill {
            ("skill", path.parent().unwrap().file_name().unwrap().to_str().unwrap())
        } else {
            let Some(name) = crate::launch::staging::rule::markdown_stem(filename) else { continue };
            if path.components().count() < 2 { continue }
            match path.iter().next().unwrap().to_str().unwrap() {
                "commands" => ("command", name),
                "agents" => ("agent", name),
                "rules" if native || filename.to_ascii_lowercase().ends_with(".mdc") =>
                    ("rule", name),
                _ => continue,
            }
        };
        let contents = super::read_artifact_file(&mut tree.open(source)?, &source_root.join(source))?;
        let mut record = json!({
            "id": format!(".agents:{}:{target}", selector.display()),
            "kind": kind, "name": name, "module": ".agents", "winner": "project",
            "evidence": "generated", "properties": {
                "source_digest": digest(&contents), "source_kind": kind, "target": target,
            },
        });
        if !raw && skill {
            record["evidence"] = "declared".into();
            record["properties"]["native_source_path"] = format!(".agents/{}", selector.display()).into();
            add_artifact(plan, record, "", &[], None);
            continue;
        }
        let omission = if !enabled && !raw {
            Some("disabled by AGENTPACK_DOT_AGENTS")
        } else {
            (!enabled || !selected.allows_authored_path(&selector)).then_some("disabled by mode or lock")
        };
        if !raw {
            let Some(projection) = named::plan(&path, &contents, ".agents", target, &mut BTreeSet::new(), &mut BTreeSet::new())? else { continue };
            if omission.is_none() {
                record["kind"] = "skill".into();
            }
            add_artifact(plan, record, projection.path.to_str().unwrap(), projection.rendered.as_bytes(), omission);
        } else {
            let output = if !native && kind == "rule" {
                format!("rules/dot-agents--{}", source.to_str().unwrap().replace('/', "--"))
            } else {
                path.to_str().unwrap().to_owned()
            };
            add_artifact(plan, record, &output, &contents, omission);
        }
    }
    tree.validate(pm)
}

fn rule_source(path: &Path) -> bool {
    let mut parts = path.iter();
    match parts.next().and_then(|part| part.to_str()) {
        Some("rules") => parts.next().is_some(),
        Some(".agents" | ".claude" | ".cursor" | ".grok" | ".omp" | ".opencode") => {
            parts.next().is_some_and(|part| part == "rules") && parts.next().is_some()
        }
        _ => false,
    }
}

fn add_skill(
    plan: &mut Vec<Value>,
    module: &str,
    name: &str,
    relative: &str,
    contents: &[u8],
    omission: Option<&str>,
    projected: bool,
) -> Result<(), Error> {
    let output = if projected { format!("skills/{name}/SKILL.md") } else { String::new() };
    let record = json!({
        "id": format!("{module}:{relative}"), "kind": "skill", "name": name, "module": module, "winner": "package",
        "evidence": "generated", "properties": {"source_digest": digest(contents), "source_kind": "skill"},
    });
    let rendered = render_markdown(contents, MarkdownKind::Skill, "SKILL.md")
        .ok_or_else(|| super::unsupported(format!("skill frontmatter in {module}")))?;
    add_artifact(plan, record, &output, rendered.as_bytes(), omission);
    Ok(())
}

fn digest(data: &[u8]) -> String {
    format!("sha256:{}", super::provenance::hex(&Sha256::digest(data)))
}

fn add_artifact(
    plan: &mut Vec<Value>,
    mut record: Value,
    output: &str,
    rendered: &[u8],
    omission: Option<&str>,
) {
    if let Some(reason) = omission {
        record["omitted"] = true.into();
        record["reason"] = reason.into();
    } else {
        for prior in plan
            .iter_mut()
            .filter(|prior| prior["omitted"] != true
                && (record["properties"]["target"].is_null() || prior["properties"]["target"].is_null()
                    || record["properties"]["target"] == prior["properties"]["target"])
                && if output.is_empty() {
                prior["kind"] == record["kind"] && prior["name"] == record["name"]
            } else {
                prior["output_path"] == output
            })
        {
            prior["omitted"] = true.into();
            prior["reason"] = format!("overridden by {}", record["id"].as_str().unwrap()).into();
            prior["winner"] = record["winner"].clone();
        }
        if !output.is_empty() {
            record["output_path"] = output.into();
            record["properties"]["output_path"] = output.into();
            record["properties"]["rendered_digest"] = digest(rendered).into();
        }
    }
    plan.push(record);
}

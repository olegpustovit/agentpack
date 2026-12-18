use super::plugin::{named, rules::project_rule};
use super::{
    Error, Handle, MarkdownKind, authored, io_error, list_files, overlay, render_markdown,
    skill_folder, staging_profile, validate_cache_key, verify,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, BTreeSet}, fs, path::Path};

pub(crate) fn planned_artifacts(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
    manifest: &[u8],
    lock: &[u8],
    home: &Path,
) -> Result<Option<Vec<Value>>, String> {
    match plan(
        pm, definition, workspace, mode, target, manifest, lock, home,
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
) -> Result<Vec<Value>, Error> {
    if target == "claude" {
        let user_home =
            std::env::var_os("HOME").ok_or_else(|| super::rejected("cannot find the user home"))?;
        for root in [
            &workspace.join(".claude/skills"),
            &Path::new(&user_home).join(".claude/skills"),
        ] {
            match fs::read_dir(root) {
                Ok(entries) => {
                    if entries
                        .into_iter()
                        .next()
                        .transpose()
                        .map_err(|error| io_error(root, error))?
                        .is_some()
                    {
                        return Err(super::unsupported("ambient Claude skills"));
                    }
                }
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(io_error(root, error));
                }
                _ => {}
            }
        }
    }
    let manifest = super::decode_manifest(pm, manifest, definition)?;
    let lock = super::read_lock(pm, Some(lock))?;
    let selected = staging_profile(workspace, Some(&manifest), &lock, mode, true)?;
    let flags = overlay(pm, &lock)?;
    let mut packages: Vec<_> = lock.packages.iter().zip(flags).collect();
    packages.sort_by_key(|(package, _)| (package.kind.as_str(), package.cache_key.as_str()));
    let cache = home.join("cache");
    let mut plan = Vec::new();
    let mut mcp = BTreeMap::new();
    for (package, flags) in packages {
        validate_cache_key(package)?;
        let source = cache.join(&package.cache_key);
        let flags = if package.kind == "skill" {
            flags & 3
        } else {
            flags & 1
        };
        let omitted = |path: &Path| {
            if !selected.allows_package_path(&package.module, path) {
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
                omitted(path),
                false,
            )?;
        } else {
            if target == "claude" && flags == 0
                && selected.allows_package_path(&package.module, Path::new("mcp.json"))
            {
                crate::cli::definition::mcp::plugin_entries(&mut mcp, &source, &package.module);
            }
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
            let files = list_files(pm, &source)?;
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
                    (path.components().count() == 2 && path.ends_with("SKILL.md")
                        && selected.allows_package_path(&package.module, &Path::new("skills").join(path)))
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
                let omission = omitted(path);
                let mut unused_names = BTreeSet::new();
                let mut unused_flattened = BTreeSet::new();
                let (names, flattened) = if omission.is_none() {
                    (&mut skill_names, &mut flattened)
                } else {
                    (&mut unused_names, &mut unused_flattened)
                };
                let Some(projection) = named::plan(path, &contents, &package.module, target, names, flattened)? else {
                    continue;
                };
                let category = if path.starts_with("commands") { "command" } else { "agent" };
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
                if omission.is_none() && !projection.dropped_fields.is_empty() {
                    record["properties"]["dropped_fields"] = json!(projection.dropped_fields);
                }
                add_artifact(
                    &mut plan,
                    record,
                    projection.path.to_str().unwrap(),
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
                let omission = omitted(path);
                let mut unused_names = BTreeSet::new();
                let names = if omission.is_none() { &mut skill_names } else { &mut unused_names };
                let rule = project_rule(path, text, target, names, None).unwrap();
                let converted = rule.path.starts_with("skills") && omission.is_none();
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
                    rule.path.to_str().unwrap(),
                    rule.rendered.as_bytes(),
                    omitted(path),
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
                    omitted(path),
                    false,
                )?;
            }
        }
        verify(pm, &source, &package.content_hash)?;
    }
    let authored = match target {
        "claude" | "codex" => authored::Tree::read(pm, workspace.join(authored::SKILLS))?,
        _ => None,
    };
    if let Some(authored) = authored {
        for path in &authored.files {
            if !path.ends_with("SKILL.md") || path.components().count() != 2 {
                continue;
            }
            let relative = format!("skills/{}", path.to_str().unwrap());
            let folder = path
                .components()
                .next()
                .unwrap()
                .as_os_str()
                .to_str()
                .unwrap();
            let enabled = selected.allows_authored_skill(path)
                && std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() != Some("0".as_ref());
            let contents = super::read_artifact_file(
                &mut authored.open(path)?,
                &workspace.join(".agents").join(&relative),
            )?;
            if target == "codex" {
                plan.push(json!({
                    "id": format!(".agents:{relative}:codex"),
                    "kind": "skill", "name": folder, "module": ".agents", "winner": "project",
                    "evidence": "declared", "properties": {
                        "source_digest": digest(&contents), "source_kind": "skill", "target": "codex",
                        "native_source_path": format!(".agents/{relative}"),
                    },
                }));
                continue;
            }
            add_skill(
                &mut plan,
                ".agents",
                folder,
                &relative,
                &contents,
                (!enabled).then_some("disabled by mode or lock"),
                true,
            )?;
        }
        authored.validate(pm)?;
    }
    if matches!(target, "claude" | "codex") {
        for root in authored::NAMED.into_iter().chain((target == "claude").then_some(authored::RULES)) {
            let source_root = workspace.join(root);
            let Some(tree) = authored::Tree::read(pm, source_root.clone())? else { continue };
            let category = source_root.file_name().unwrap().to_str().unwrap();
            let kind = match category {
                "commands" => "command",
                "rules" => "rule",
                _ => "agent",
            };
            for source in &tree.files {
                let path = Path::new(category).join(source);
                let filename = source.file_name().unwrap().to_str().unwrap();
                let Some(stem) = crate::launch::staging::rule::markdown_stem(filename) else { continue };
                let contents = super::read_artifact_file(&mut tree.open(source)?, &source_root.join(source))?;
                let (name, output, rendered) = if kind == "rule" {
                    let Some(output) = authored::rule_output(source) else { continue };
                    (stem.to_owned(), output, None)
                } else {
                    let Some(projection) = named::plan(&path, &contents, ".agents", target, &mut BTreeSet::new(), &mut BTreeSet::new())? else { continue };
                    if target == "claude" {
                        (projection.source_name, path.clone(), None)
                    } else {
                        (projection.source_name, projection.path, Some(projection.rendered))
                    }
                };
                let disabled = std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() == Some("0".as_ref());
                let reason = if disabled && target == "codex" {
                    Some("disabled by AGENTPACK_DOT_AGENTS")
                } else if disabled || !selected.allows_authored_path(&path) {
                    Some("disabled by mode or lock")
                } else {
                    None
                };
                let record = json!({
                    "id": format!(".agents:{}:{target}", path.display()),
                    "kind": if target == "codex" && reason.is_none() { "skill" } else { kind },
                    "name": name, "module": ".agents", "winner": "project",
                    "evidence": "generated", "properties": {
                        "source_digest": digest(&contents), "source_kind": kind, "target": target,
                    },
                });
                let rendered = rendered.as_deref().map_or(contents.as_slice(), str::as_bytes);
                add_artifact(&mut plan, record, output.to_str().unwrap(), rendered, reason);
            }
            tree.validate(pm)?;
        }
    }
    if target == "claude" {
        use crate::launch::claude::{mcp_warning, project_mcp};
        let mcp = super::mcp_stage::finish(mcp, workspace, Some(&manifest), &selected);
        let definitions: BTreeMap<_, _> = mcp.iter().map(|(name, entry)| {
            let mut server = entry.server.clone();
            if let Some(fields) = server.as_object_mut() {
                fields.remove("credential");
            }
            (name, server)
        }).collect();
        let config = json!({"servers": definitions});
        let projection = project_mcp(&config)?;
        for (name, entry) in mcp {
            let mut properties = json!({"target": target, "source": entry.source});
            if let Some(field) = projection.as_ref().and_then(|projection| projection.omissions.get(name.as_str())) {
                properties["dropped_fields"] = json!([field]);
                properties["warnings"] = json!([mcp_warning(&name, field)]);
            }
            let mut record = json!({
                "id": format!("mcp:{name}:{target}"), "kind": "mcp_server", "name": name,
                "winner": entry.source, "evidence": "generated", "properties": properties,
            });
            if let Some(module) = entry.module {
                record["module"] = module.into();
            }
            plan.push(record);
        }
    }
    Ok(plan)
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
    authored: bool,
) -> Result<(), Error> {
    let id = if authored {
        format!("{module}:{relative}:claude")
    } else {
        format!("{module}:{relative}")
    };
    let winner = if authored { "project" } else { "package" };
    let output = format!("skills/{name}/SKILL.md");
    if authored
        && plan.iter().any(|prior| {
            prior["kind"] == "skill"
                && prior["name"]
                    .as_str()
                    .is_some_and(|prior| prior.eq_ignore_ascii_case(name))
        })
    {
        return Err(super::unsupported(
            "authored Claude skill shadows a package skill",
        ));
    }
    let mut record = json!({
        "id": id, "kind": "skill", "name": name, "module": module, "winner": winner,
        "evidence": "generated", "properties": {"source_digest": digest(contents), "source_kind": "skill"},
    });
    if authored {
        record["properties"]["target"] = "claude".into();
    }
    let rendered = render_markdown(contents, MarkdownKind::Skill, "SKILL.md")
        .ok_or_else(|| super::unsupported(format!("skill frontmatter in {module}")))?;
    let projected = if authored {
        contents
    } else {
        rendered.as_bytes()
    };
    add_artifact(plan, record, &output, projected, omission);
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
            .filter(|prior| prior["output_path"] == output && prior["omitted"] != true)
        {
            prior["omitted"] = true.into();
            prior["reason"] = format!("overridden by {}", record["id"].as_str().unwrap()).into();
            prior["winner"] = record["winner"].clone();
        }
        record["output_path"] = output.into();
        record["properties"]["output_path"] = output.into();
        record["properties"]["rendered_digest"] = digest(rendered).into();
    }
    plan.push(record);
}

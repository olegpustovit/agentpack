use super::plugin::{named, rules::project_rule};
use super::{
    authored, io_error, list_files, overlay, skill_folder, staging_profile,
    validate_cache_key, verify, Error, Handle,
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
    let selected = staging_profile(workspace, Some(&manifest), &lock, mode, true, false)?;
    let flags = overlay(pm, &lock)?;
    let mut packages: Vec<_> = lock.packages.iter().zip(flags).collect();
    packages.sort_by_key(|(package, _)| (package.kind.as_str(), package.cache_key.as_str()));
    let cache = home.join("cache");
    super::validate_selectors(&selected, workspace, &cache, Some(&manifest), &lock)?;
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
            if !selected.package(&package.module, path.to_str().unwrap()) {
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
                target,
            )?;
        } else {
            if target == "claude" && flags == 0
                && selected.package(&package.module, "mcp.json")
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
                        && selected.package(&package.module, Path::new("skills").join(path).to_str().unwrap()))
                        .then(|| path.parent().unwrap().to_str().unwrap().to_owned())
                })
                .collect();
            let mut flattened = BTreeSet::new();
            for path in files.iter().filter(|path| path.starts_with("commands") || path.starts_with("agents")) {
                let filename = path.file_name().unwrap().to_str().unwrap();
                if !super::plugin::named_artifact(filename) {
                    continue;
                }
                let mut input = super::open_package_file(&root, path)
                    .map_err(|error| io_error(&source.join(path), error))?;
                let contents = super::read_artifact_file(&mut input, &source.join(path))?;
                let omission = omitted(path);
                let reserved = omission.is_none().then_some(&mut skill_names);
                let projection = named::render(target, path, &contents, false, false, None, reserved)
                    .map_err(super::unsupported)?;
                let mut output = projection.files.into_iter().next().unwrap();
                if output.path.starts_with("agents") && output.path != *path && omission.is_none() && !flattened.insert(output.path.clone()) {
                    output.path = path.clone();
                }
                let category = if path.starts_with("commands") { "command" } else { "agent" };
                let kind = if omission.is_none() && output.path.starts_with("skills") { "skill" } else { category };
                let name = path.file_stem().unwrap().to_str().unwrap();
                let mut record = json!({
                    "id":format!("{}:{}", package.module, path.display()), "kind":kind,
                    "name": name, "module":package.module, "winner":"package", "evidence":"generated",
                    "properties":{"source_digest":digest(&contents),"source_kind":category},
                });
                if target == "codex" && category == "agent" && selected.package(&package.module, path.to_str().unwrap()) {
                    record["properties"]["additional_outputs"] = json!([format!("agents/{name}.toml")]);
                }
                if omission.is_none() && !projection.dropped_fields.is_empty() {
                    record["properties"]["dropped_fields"] = json!(projection.dropped_fields);
                }
                add_artifact(&mut plan, record, output.path.to_str().unwrap(), &output.bytes, omission);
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
                    target,
                )?;
            }
        }
        verify(pm, &source, &package.content_hash)?;
    }
    let authored = authored::Authored::read(pm, workspace)?;
    if matches!(target, "claude" | "codex") {
        let overlay_enabled =
            std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() != Some("0".as_ref());
        for (path, file) in authored.files() {
            let relative = path.to_str().unwrap();
            let enabled = selected.authored(relative) && overlay_enabled;
            if path.starts_with("skills")
                && path.ends_with("SKILL.md")
                && path.components().count() == 3
            {
                let folder = path
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap();
                let contents =
                    super::read_artifact_file(&mut file?, &workspace.join(".agents").join(&path))?;
                if target == "codex" {
                    plan.push(json!({
                        "id": format!(".agents:{relative}:codex"),
                        "kind": "skill", "name": folder, "module": ".agents", "winner": "project",
                        "evidence": "declared", "properties": {
                            "source_digest": digest(&contents), "source_kind": "skill", "target": "codex",
                            "native_source_path": format!(".agents/{relative}"),
                        },
                    }));
                } else {
                    add_skill(
                        &mut plan,
                        ".agents",
                        folder,
                        relative,
                        &contents,
                        (!enabled).then_some("disabled by mode or lock"),
                        true,
                        target,
                    )?;
                }
                continue;
            }
            if target == "claude" && path.starts_with("rules") && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mdc")) {
                let output = format!("rules/dot-agents--{}", relative.strip_prefix("rules/").unwrap().replace('/', "--"));
                let contents = super::read_artifact_file(&mut file?, &workspace.join(".agents").join(&path))?;
                let record = json!({
                    "id": format!(".agents:{relative}:claude"), "kind": "rule",
                    "name": path.file_stem().unwrap().to_str().unwrap(), "module": ".agents",
                    "winner": "project", "evidence": "generated", "properties": {
                        "source_digest": digest(&contents), "source_kind": "rule", "target": "claude",
                    },
                });
                add_artifact(&mut plan, record, &output, &contents, (!enabled).then_some("disabled by mode or lock"));
                continue;
            }
            let category = match path.iter().next().and_then(|part| part.to_str()) {
                Some("commands") => "command",
                Some("agents") => "agent",
                _ => continue,
            };
            if !super::plugin::named_artifact(path.file_name().unwrap().to_str().unwrap()) {
                continue;
            }
            let contents =
                super::read_artifact_file(&mut file?, &workspace.join(".agents").join(&path))?;
            let projection = named::render(target, &path, &contents, false, false, None, None)
                .map_err(super::unsupported)?;
            let output = projection.files.into_iter().next().unwrap();
            let reason = if !overlay_enabled && target == "codex" {
                Some("disabled by AGENTPACK_DOT_AGENTS")
            } else {
                (!enabled).then_some("disabled by mode or lock")
            };
            let record = json!({
                "id": format!(".agents:{relative}:{target}"),
                "kind": if target == "codex" && enabled { "skill" } else { category },
                "name": path.file_stem().unwrap().to_str().unwrap(), "module": ".agents", "winner": "project",
                "evidence": "generated", "properties": {
                    "source_digest": digest(&contents), "source_kind": category, "target": target,
                },
            });
            let (path, bytes) = if target == "claude" {
                (relative, contents.as_slice())
            } else {
                (output.path.to_str().unwrap(), output.bytes.as_slice())
            };
            add_artifact(&mut plan, record, path, bytes, reason);
        }
    }
    if target == "claude" {
        use crate::launch::claude::{mcp_warning, project_mcp};
        let mcp = super::mcp_stage::finish(mcp, authored.mcp().as_ref(), Some(&manifest), &selected);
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
    authored.validate(pm, workspace)?;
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
    target: &str,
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
    let rendered = super::plugin::named::render_skill(target, contents, name)
        .map_err(super::unsupported)?;
    let projected = if authored { contents } else { rendered.as_bytes() };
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

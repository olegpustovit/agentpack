use super::plugin::{named, rules::project_rule};
use super::{
    authored, hooks, io_error, overlay, skill_folder, staging_profile,
    validate_cache_key, verify, Error, Handle,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, BTreeSet}, path::Path};
mod mcp_plan;

pub(crate) struct ArtifactPlan {
    pub(crate) artifacts: Vec<Value>,
    pub(crate) findings: Vec<Value>,
}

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
) -> Result<Option<(ArtifactPlan, bool)>, String> {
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
) -> Result<(ArtifactPlan, bool), Error> {
    let manifest = super::decode_manifest(pm, manifest, definition)?;
    let lock = super::read_lock(pm, Some(lock))?;
    let selected = staging_profile(workspace, Some(&manifest), &lock, mode, true, true)?;
    let flags = overlay(pm, &lock)?;
    let mut packages: Vec<_> = lock.packages.iter().zip(flags).collect();
    packages.sort_by_key(|(package, _)| (package.kind.as_str(), package.cache_key.as_str()));
    let cache = home.join("cache");
    if cache_ready {
        super::validate_selectors(&selected, workspace, &cache, Some(&manifest), &lock)?;
    }
    let mut plan = Vec::new();
    let (_, state, _) = super::generation::locations(definition)?;
    let component = crate::cli::definition::mode_component(mode);
    let staging = crate::cli::definition::package::Staging::read(&state, &component)?;
    let stage = &staging.generation;
    let codex = matches!(target, "" | "codex")
        .then(|| staging.harness_root(&state, &component, "codex"))
        .transpose()?;
    let _codex_lease = codex
        .as_ref()
        .map(|root| {
            crate::launch::codex::generation::lease_for_observation(definition, mode, stage, root)
        })
        .transpose()?;
    let mut hooks = hooks::HookArtifacts::new(target, stage, codex.as_deref());
    let authored = authored::Authored::read(pm, workspace)?;
    if cache_ready {
        hooks.read_codex_seeds(pm, workspace, &authored, &selected)?;
    }
    let mut mcp = BTreeMap::new();
    let mut language_servers = super::lsp::LanguageServers::default();
    let mut harnesses = crate::launch::staging::HarnessLibraries::default();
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
        let hooks_selected = flags & 2 == 0 && selected.any_package(&package.module);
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
        let root = super::open_package_root(&source)?;
        if !package.content_hash.is_empty() {
            verify(pm, &source, &package.content_hash)?;
        }
        if hooks_selected {
            let sources = hooks::package_sources(&source, &package.module, &selected)?;
            let origin = hooks::Origin { module: &package.module, key: &package.cache_key, layer: if package.kind == "skill" { 2 } else { 1 }, root: &source };
            hooks.add_origin(pm, &origin, &sources, &selected)?;
        }
        if package.kind == "skill" {
            let folder = skill_folder(package)?;
            let files = super::plugin::files::package_files(pm, &source, &package.module, false)?;
            let path = files.iter().find(|file| file.output == Path::new("SKILL.md"))
                .map(|file| file.source.as_path()).ok_or_else(|| super::unsupported("bare skill has no readable SKILL.md"))?;
            let mut input = super::open_package_file(&root, path)
                .map_err(|error| io_error(&source.join(path), error))?;
            let contents = super::read_artifact_file(&mut input, &source.join(path))?;
            add_skill(
                &mut plan,
                &package.module,
                &folder,
                path.to_str().unwrap(),
                &contents,
                omitted(path),
                false,
                target,
            )?;
        } else {
            if flags == 0 {
                language_servers.collect_sources(&source, package, &selected)?;
            }
            if flags == 0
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
            let files = super::plugin::files::package_files(pm, &source, &package.module, true)?;
            let components = files.iter().map(|file| (super::plugin::files::component_path(&file.output), file));
            let mut skill_names: BTreeSet<_> = components
                .clone()
                .filter_map(|(path, file)| {
                    let path = path.strip_prefix("skills").ok()?;
                    (path.components().count() == 2 && path.ends_with("SKILL.md")
                        && selected.package(&package.module, file.source.to_str().unwrap()))
                        .then(|| path.parent().unwrap().to_str().unwrap().to_owned())
                })
                .collect();
            let mut flattened = BTreeSet::new();
            for (path, file) in components.clone() {
                if path.starts_with("commands") || path.starts_with("agents") {
                    let filename = path.file_name().unwrap().to_str().unwrap();
                    if !super::plugin::named_artifact(filename) {
                        continue;
                    }
                    let mut input = super::open_package_file(&root, &file.source)
                        .map_err(|error| io_error(&source.join(&file.source), error))?;
                    let contents = super::read_artifact_file(&mut input, &source.join(&file.source))?;
                    let omission = omitted(&file.source);
                    let category = if path.starts_with("commands") { "command" } else { "agent" };
                    let name = path.file_stem().unwrap().to_str().unwrap();
                    let mut record = json!({
                        "id":format!("{}:{}", package.module, file.source.display()), "kind":category,
                        "name": name, "module":package.module, "winner":"package", "evidence":"generated",
                        "properties":{"source_digest":digest(&contents),"source_kind":category},
                    });
                    if target.is_empty() {
                        add_artifact(&mut plan, record, "", &[], omission);
                        continue;
                    }
                    let reserved = omission.is_none().then_some(&mut skill_names);
                    let projection = named::render(target, path, &contents, false, false, None, reserved)
                        .map_err(super::unsupported)?;
                    let mut output = projection.files.into_iter().next().unwrap();
                    if output.path.starts_with("agents") && output.path != *path && omission.is_none() && !flattened.insert(output.path.clone()) {
                        output.path = path.to_owned();
                    }
                    if omission.is_none() && output.path.starts_with("skills") {
                        record["kind"] = "skill".into();
                    }
                    if target == "codex" && category == "agent" && selected.package(&package.module, file.source.to_str().unwrap()) {
                        record["properties"]["additional_outputs"] = json!([format!("agents/{name}.toml")]);
                    }
                    if omission.is_none() && !projection.dropped_fields.is_empty() {
                        record["properties"]["dropped_fields"] = json!(projection.dropped_fields);
                    }
                    add_artifact(&mut plan, record, output.path.to_str().unwrap(), &output.bytes, omission);
                } else if rule_source(&file.output) {
                    let path = &file.output;
                    let filename = path.file_name().unwrap().to_str().unwrap();
                    let Some(stem) = crate::launch::staging::rule::markdown_stem(filename) else {
                        continue;
                    };
                    let mut input = super::open_package_file(&root, &file.source)
                        .map_err(|error| io_error(&source.join(&file.source), error))?;
                    let contents = super::read_artifact_file(&mut input, &source.join(&file.source))?;
                    let text = std::str::from_utf8(&contents)
                        .map_err(|_| super::unsupported("invalid rule encoding"))?;
                    let omission = omitted(&file.source);
                    let mut record = json!({
                        "id":format!("{}:{}", package.module, file.source.display()),"kind":"rule",
                        "name":stem,"module":package.module,"winner":"package","evidence":"generated",
                        "properties":{"source_digest":digest(&contents),"source_kind":"rule"},
                    });
                    if target.is_empty() || omission.is_some() {
                        add_artifact(&mut plan, record, "", &[], omission);
                        continue;
                    }
                    let rule = project_rule(path, stem, text, target, &mut skill_names, None, &mut harnesses)?;
                    let converted = rule.path.starts_with("skills");
                    if converted {
                        record["kind"] = "skill".into();
                    }
                    if rule.loses_scope && converted {
                        record["properties"]["scope_preserved"] = false.into();
                    }
                    record_dropped_fields(&mut record, text, &rule.rendered);
                    add_artifact(
                        &mut plan,
                        record,
                        rule.path.to_str().unwrap(),
                        rule.rendered.as_bytes(),
                        omitted(&file.source),
                    );
                }
            }
            for (path, file) in components.filter(|(path, _)| {
                path.starts_with("skills") && path.ends_with("SKILL.md") && path.components().count() == 3
            }) {
                let mut input = super::open_package_file(&root, &file.source)
                    .map_err(|error| io_error(&source.join(&file.source), error))?;
                let contents = super::read_artifact_file(&mut input, &source.join(&file.source))?;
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
                    file.source.to_str().unwrap(),
                    &contents,
                    omitted(&file.source),
                    false,
                    target,
                )?;
            }
        }
        verify(pm, &source, &package.content_hash)?;
    }
    let authored_targets = ["claude", "codex"].into_iter().filter(|output| target.is_empty() || target == *output);
    let overlay_enabled = std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() != Some("0".as_ref());
    for target in authored_targets.clone() {
        for (path, file) in authored.files(workspace, None) {
            let Ok(output) = path.strip_prefix(target) else {
                continue;
            };
            let Some(filename) = output.file_name().and_then(std::ffi::OsStr::to_str) else {
                continue;
            };
            let (kind, name) = if output.starts_with("skills") && filename == "SKILL.md" && output.components().count() == 3 {
                ("skill", output.parent().unwrap().file_name().unwrap())
            } else if output.components().count() >= 2 && super::plugin::named_artifact(filename) {
                let kind = match output.iter().next().and_then(std::ffi::OsStr::to_str) {
                    Some("commands") => "command",
                    Some("agents") => "agent",
                    Some("rules") => "rule",
                    _ => continue,
                };
                (kind, output.file_stem().unwrap())
            } else {
                continue;
            };
            let relative = path.to_str().unwrap();
            let contents = super::read_artifact_file(&mut file?, &workspace.join(".agents").join(&path))?;
            let record = json!({
                "id": format!(".agents:{relative}:{target}"), "kind": kind, "name": name.to_str().unwrap(),
                "module": ".agents", "winner": "project", "evidence": "generated", "properties": {
                    "source_digest": digest(&contents), "source_kind": kind, "target": target,
                },
            });
            let omission = (!overlay_enabled || !selected.authored(relative)).then_some("disabled by mode or lock");
            add_artifact(&mut plan, record, output.to_str().unwrap(), &contents, omission);
        }
    }
    for target in authored_targets {
        let components = if target == "claude" {
            &["rules", "skills", "agents", "commands"][..]
        } else {
            &["skills", "agents", "commands"][..]
        };
        for (path, file) in authored.files(workspace, Some(components)) {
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
                    let record = json!({
                        "id": format!(".agents:{relative}:codex"),
                        "kind": "skill", "name": folder, "module": ".agents", "winner": "project",
                        "evidence": "declared", "properties": {
                            "source_digest": digest(&contents), "source_kind": "skill", "target": "codex",
                            "native_source_path": format!(".agents/{relative}"),
                        },
                    });
                    add_artifact(&mut plan, record, "", &[], None);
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
    if !cache_ready {
        authored.validate(pm, workspace)?;
        return Ok((ArtifactPlan { artifacts: plan, findings: Vec::new() }, false));
    }
    let dot_agents = workspace.join(".agents");
    if selected.authored("hooks/hooks.json") {
        if let Some(source) = hooks::authored_source(&dot_agents)? {
            let origin = hooks::Origin { module: "dot-agents", key: "dot-agents-dot-agents", layer: 3, root: &dot_agents };
            hooks.add_origin(pm, &origin, &[source], &selected)?;
        }
    }
    let ArtifactPlan { artifacts, findings } = hooks.finish(workspace)?;
    plan.extend(artifacts);
    let mcp = super::mcp_stage::finish_with_warnings(mcp, authored.mcp().as_ref(), Some(&manifest), &selected, &lock, |name, reason| {
        let count = plan.iter().filter(|item| item["kind"] == "mcp_omission").count();
        plan.push(json!({"id":format!("mcp-omission:{count}"), "kind":"mcp_omission",
            "name":name, "winner":"omitted", "omitted":true, "reason":reason, "evidence":"generated"}));
    });
    let seeds = mcp_plan::artifacts(pm, &mut plan, mcp, &lock, &selected, definition, workspace, &cache, stage, target)?;
    lsp_artifacts(&mut plan, language_servers, definition, workspace, stage, target, &seeds)?;
    authored.validate(pm, workspace)?;
    Ok((ArtifactPlan { artifacts: plan, findings }, true))
}

fn lsp_artifacts(
    plan: &mut Vec<Value>,
    servers: super::lsp::LanguageServers,
    definition: &Path,
    workspace: &Path,
    stage: &Path,
    target: &str,
    seeds: &mcp_plan::Seeds,
) -> Result<(), Error> {
    for (index, (source, warning)) in servers.warnings.iter().enumerate() {
        plan.push(json!({
            "id": format!("lsp-source-omission:{index}"), "kind": "lsp_omission",
            "name": source, "winner": "omitted", "omitted": true,
            "reason": warning, "evidence": "generated",
        }));
    }
    if !matches!(target, "" | "claude" | "grok" | "omp" | "opencode") {
        return Ok(());
    }
    let contents = servers.render(definition, stage, None)?;
    let record = |plan: &mut Vec<Value>, target, file, contents: &str| {
        plan.push(json!({
            "id": format!("lsp-file:{target}:{file}"), "kind": "lsp_file",
            "name": file, "winner": "merged", "output_path": file, "evidence": "generated",
            "properties": {"target": target, "scope": "lsp", "rendered_digest": digest(contents.as_bytes())},
        }));
    };
    if matches!(target, "" | "claude") {
        record(plan, "claude", ".lsp.json", &contents);
    }
    if matches!(target, "" | "opencode") {
        let profile = crate::launch::opencode::Profile::for_preflight(workspace)?;
        let mut library = crate::libraries::load_pinned("harness_opencode")?.allocate()?;
        let servers = serde_json::from_str(&contents).map_err(|_| super::rejected("invalid language server projection"))?;
        let projection = profile.project_lsp(&mut library, workspace, servers, seeds.opencode.as_deref())?;
        if let Some(contents) = projection.config {
            record(plan, "opencode", profile.config_file, &contents);
        }
        for (index, warning) in projection.warnings.into_iter().enumerate() {
            plan.push(json!({
                "id": format!("lsp-warning:opencode:{index}"), "kind": "lsp_omission",
                "name": "opencode", "winner": "omitted", "omitted": true,
                "reason": warning, "evidence": "generated",
            }));
        }
        for name in projection.omitted {
            plan.push(json!({
                "id": format!("lsp:opencode:{name}"), "kind": "lsp_server", "name": name,
                "winner": "user", "omitted": true, "reason": "existing target configuration wins",
                "evidence": "generated",
            }));
        }
    }
    if matches!(target, "" | "grok") {
        settings::append_grok_lsp(plan, &contents, seeds.grok.as_deref())?;
    }
    if matches!(target, "" | "omp") {
        record(plan, "omp", ".lsp.json", &contents);
    }
    Ok(())
}

fn rule_source(path: &Path) -> bool {
    let path = super::plugin::files::component_path(path);
    path.starts_with("rules") && path.components().count() > 1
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
    let mut record = json!({
        "id": id, "kind": "skill", "name": name, "module": module, "winner": winner,
        "evidence": "generated", "properties": {"source_digest": digest(contents), "source_kind": "skill"},
    });
    if authored {
        record["properties"]["target"] = "claude".into();
    }
    if target.is_empty() {
        add_artifact(plan, record, "", &[], omission);
        return Ok(());
    }
    let rendered = super::plugin::named::render_skill(target, contents, name)
        .map_err(super::unsupported)?;
    if !authored && omission.is_none() {
        record_dropped_fields(&mut record, std::str::from_utf8(contents).unwrap(), &rendered);
    }
    let projected = if authored { contents } else { rendered.as_bytes() };
    add_artifact(plan, record, &output, projected, omission);
    Ok(())
}

fn record_dropped_fields(record: &mut Value, source: &str, rendered: &str) {
    use crate::launch::staging::rule::split_frontmatter;
    let (source, _) = split_frontmatter(source);
    let (rendered, _) = split_frontmatter(rendered);
    let mut dropped: Vec<_> = source.keys().filter(|key| {
        !matches!(key.as_str(), "name" | "description" | "disable-model-invocation" | "alwaysApply" | "globs")
            && !rendered.contains_key(*key)
    }).collect();
    dropped.sort_unstable();
    if !dropped.is_empty() {
        record["properties"]["dropped_fields"] = json!(dropped);
    }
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
        if !output.is_empty() {
            record["output_path"] = output.into();
            record["properties"]["output_path"] = output.into();
            record["properties"]["rendered_digest"] = digest(rendered).into();
        }
        let target = record["properties"]["target"].as_str();
        let mut overrides = Vec::new();
        for prior in plan.iter_mut().filter(|prior| {
            match (target, prior["properties"]["target"].as_str()) {
                (Some(current), Some(previous)) => current == previous,
                _ => true,
            }
        }) {
            let same_output = if output.is_empty() {
                prior["kind"] == record["kind"] && prior["name"] == record["name"]
            } else {
                prior["output_path"] == output
            };
            if same_output && prior["omitted"] != true {
                prior["omitted"] = true.into();
                prior["reason"] = format!("overridden by {}", record["id"].as_str().unwrap()).into();
                prior["winner"] = record["winner"].clone();
            }
            let overlaps: Vec<_> = artifact_outputs(&record)
                .filter(|path| !(*path == output && prior["output_path"] == *path))
                .filter(|path| artifact_outputs(prior).any(|earlier| earlier == *path))
                .collect();
            for path in overlaps {
                let overwritten = prior["properties"].as_object_mut().unwrap()
                    .entry("overwritten_outputs").or_insert_with(|| json!([]));
                let overwritten = overwritten.as_array_mut().unwrap();
                if !overwritten.iter().any(|previous| previous == path) {
                    overwritten.push(path.into());
                }
                if !overrides.contains(&path) {
                    overrides.push(path);
                }
            }
        }
        if !overrides.is_empty() {
            record["properties"]["overrides_outputs"] = json!(overrides);
        }
    }
    plan.push(record);
}

fn artifact_outputs(record: &Value) -> impl Iterator<Item = &str> {
    record["output_path"].as_str().into_iter().chain(
        record["properties"]["additional_outputs"]
            .as_array().into_iter().flatten().filter_map(Value::as_str),
    )
}

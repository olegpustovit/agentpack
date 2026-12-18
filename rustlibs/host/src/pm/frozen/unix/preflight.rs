use super::{
    authored, io_error, list_files, overlay, render_markdown, skill_folder, staging_profile,
    validate_cache_key, verify, Error, Handle, MarkdownKind,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

pub(crate) fn skill_artifacts(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
    manifest: &[u8],
    lock: &[u8],
    home: &Path,
) -> Result<Option<Vec<Value>>, String> {
    match plan(pm, definition, workspace, mode, target, manifest, lock, home) {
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
                    return Err(io_error(root, error))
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
    for (package, flags) in packages {
        validate_cache_key(package)?;
        let source = cache.join(&package.cache_key);
        let selected_package = selected.allows("package:", &package.module);
        let flags = if package.kind == "skill" {
            flags & 3
        } else {
            flags & 1
        };
        let omission = if !selected_package {
            Some("disabled by mode")
        } else if flags != 0 {
            Some("disabled by mode or lock")
        } else {
            None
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
            let contents = bytes(&mut input, &source.join(path))?;
            add_skill(
                &mut plan,
                &package.module,
                &folder,
                "SKILL.md",
                &contents,
                omission,
                false,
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
            let files = list_files(pm, &source)?;
            if files.iter().any(|path| {
                path.starts_with("commands")
                    || path.starts_with("agents")
                    || path.starts_with("rules")
                    || path.components().next().is_some_and(|part| {
                        matches!(
                            part.as_os_str().to_str(),
                            Some(
                                ".agents" | ".claude" | ".cursor" | ".grok" | ".omp" | ".opencode"
                            )
                        )
                    })
            }) {
                return Err(super::unsupported("non-skill plugin artifacts"));
            }
            for path in files.iter().filter(|path| {
                path.starts_with("skills")
                    && path.ends_with("SKILL.md")
                    && path.components().count() == 3
            }) {
                let mut input = super::open_package_file(&root, path)
                    .map_err(|error| io_error(&source.join(path), error))?;
                let contents = bytes(&mut input, &source.join(path))?;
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
                    omission,
                    false,
                )?;
            }
        }
        verify(pm, &source, &package.content_hash)?;
    }
    if let Some(authored) = authored::Skills::read(pm, workspace)? {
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
            let contents = bytes(
                &mut authored.open(path)?,
                &workspace.join(".agents").join(&relative),
            )?;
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
    Ok(plan)
}

fn bytes(file: &mut fs::File, path: &Path) -> Result<Vec<u8>, Error> {
    use std::io::Read;
    let meta = file.metadata().map_err(|error| io_error(path, error))?;
    if !meta.is_file() || meta.len() > super::MAX_WIRE as u64 {
        return Err(super::unsupported(
            "skill source must be a bounded regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(super::MAX_WIRE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io_error(path, error))?;
    if bytes.len() > super::MAX_WIRE {
        return Err(super::unsupported(
            "skill source must be a bounded regular file",
        ));
    }
    Ok(bytes)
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
    let digest = |data: &[u8]| format!("sha256:{}", super::provenance::hex(&Sha256::digest(data)));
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
    if let Some(reason) = omission {
        record["omitted"] = true.into();
        record["reason"] = reason.into();
    } else {
        let rendered = if authored {
            digest(contents)
        } else {
            digest(rendered.as_bytes())
        };
        for prior in plan
            .iter_mut()
            .filter(|prior| prior["output_path"] == output && prior["omitted"] != true)
        {
            prior["omitted"] = true.into();
            prior["reason"] = format!("overridden by {id}").into();
            prior["winner"] = winner.into();
        }
        record["output_path"] = output.clone().into();
        record["properties"]["output_path"] = output.into();
        record["properties"]["rendered_digest"] = rendered.into();
    }
    plan.push(record);
    Ok(())
}

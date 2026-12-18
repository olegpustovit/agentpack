use super::{
    check_dot_agents, check_pins, decode_manifest, document, generation::Builder,
    launch::write_inventory, launch_state, publication, read_lock, rejected, render_packages,
    required_document, staging_profile, Error,
};
use crate::cli::definition::github;
use crate::{
    launch::staging::{ModeStage, StagedHarnesses},
    libraries::Handle,
    pm::frozen::{Output, SyncOptions},
};
use ap_abi::{ERR_OK, OP_PM_CACHE_VERIFY};
use rustix::fs::{renameat_with, RenameFlags, CWD};
use std::{collections::BTreeSet, fs, io, path::{Path, PathBuf}};

pub(in crate::pm::frozen) fn synchronize(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    options: SyncOptions,
) -> Result<(usize, usize), Error> {
    let component = crate::cli::definition::mode_component(mode);
    let builder = Builder::open_launch(definition, &component)?;
    let manifest_path = definition.join("agentpack.toml");
    let lock_path = definition.join("pack.lock");
    let manifest_bytes = document(&manifest_path)?;
    let manifest = manifest_bytes
        .as_deref()
        .map(|bytes| decode_manifest(pm, bytes, definition))
        .transpose()?;
    let mut lock_bytes = document(&lock_path)?;
    let mut lock = read_lock(pm, lock_bytes.as_deref())?;
    check_pins(pm, &lock.packages)?;
    check_dot_agents(workspace)?;
    staging_profile(workspace, manifest.as_ref(), &lock, mode, true)?;
    if !options.frozen
        && manifest
            .as_ref()
            .is_some_and(|manifest| !manifest.dependencies.is_empty())
    {
        crate::cli::definition::resolve_staging_dependencies(
            pm,
            &builder.home,
            definition,
            manifest_bytes.as_deref().unwrap(),
            options.refresh,
            options.repair,
        )?;
        let written = required_document(&lock_path)?;
        lock = read_lock(pm, Some(&written))?;
        lock_bytes = Some(written);
        check_pins(pm, &lock.packages)?;
        staging_profile(workspace, manifest.as_ref(), &lock, mode, true)?;
    }
    if lock_bytes.is_none() {
        return Err(rejected(format!("missing {}", lock_path.display())));
    }
    let skills = lock
        .packages
        .iter()
        .filter(|package| package.kind == "skill")
        .count();
    let plugins = lock.packages.len() - skills;
    let cache = builder.home.join("cache");
    if !lock.packages.is_empty() {
        fs::create_dir_all(&cache).map_err(|error| super::io_error(&cache, error))?;
        super::generation::private_dir(&cache, builder.owner)?;
    }
    for package in &lock.packages {
        restore_package(
            pm,
            &builder.home,
            &cache,
            package,
            options.repair && !options.frozen,
        )?;
    }
    let stamp = launch_state::cache_stamp(&cache, &lock.packages)?;
    let reservation = builder.reserve()?;
    let root = &reservation.root;
    let pointer = builder.pointer();
    let referenced = || {
        super::exists(&pointer).unwrap_or(true)
            && super::generation::read_pointer_file(&pointer, builder.owner, &component)
                .map_or(true, |name| {
                    root.file_name().is_some_and(|root| root == name.as_str())
                })
    };
    let result = (|| {
        let mut harnesses = stage_mode(
            pm,
            &ModeStage {
                definition,
                workspace,
                mode,
                state: &builder.state,
                root,
                agentpack: &builder.home,
            },
            workspace,
            manifest_bytes.as_deref(),
            lock_bytes.as_deref().unwrap(),
            &options.ejected_files,
        )?;
        if document(&manifest_path)? != manifest_bytes
            || document(&lock_path)? != lock_bytes
            || launch_state::cache_stamp(&cache, &lock.packages)? != stamp
        {
            return Err(rejected(
                "project definition or cache changed during staging",
            ));
        }
        let cursor = (!options.strict_external)
            .then(|| crate::launch::cursor::Overlay::install(None, &builder.state, workspace))
            .transpose()?;
        let digest = super::provenance::full_materialization(
            &builder.home, &builder.state, definition, workspace, root, mode,
        ).map_err(rejected)?;
        let materialized = serde_json::to_string(&super::provenance::Materialized { digest })
            .map_err(|error| rejected(error.to_string()))?;
        let name = format!("materialized-{}.json", builder.component);
        let published = publication::publish_generation(&builder, root, &[(&name, &materialized)], || {
            harnesses.publish_codex(root)
        });
        if published.is_ok() || referenced() {
            harnesses.retain_grok();
            if let Some(cursor) = cursor {
                cursor.commit()?;
            }
        }
        published
    })();
    if let Err(error) = result {
        if !referenced() {
            reservation.discard()?;
        }
        return Err(error);
    }
    Ok((skills, plugins))
}

pub(super) fn stage_mode(
    pm: &mut Handle,
    stage: &ModeStage<'_>,
    authored_workspace: &Path,
    manifest: Option<&[u8]>,
    lock: &[u8],
    ejected_files: &BTreeSet<PathBuf>,
) -> Result<StagedHarnesses, Error> {
    let authored_root = authored_workspace.join(super::authored::SKILLS);
    let authored = super::authored::Tree::read(pm, authored_root.clone())?;
    let rule_root = stage.workspace.join(super::authored::RULES);
    let rules = super::authored::Tree::read(pm, rule_root.clone())?;
    let project = manifest
        .map(|bytes| decode_manifest(pm, bytes, stage.definition))
        .transpose()?;
    let selected = super::ModeSelection(
        project.as_ref().and_then(|manifest| manifest.modes.get(stage.mode)),
    );
    let guides = ["claude", "codex"].map(|target| super::authored::guidance_path(stage.workspace, target, selected));
    let guide_inputs = [
        guides[0].as_deref().map(super::document).transpose()?,
        guides[1].as_deref().map(super::document).transpose()?,
    ];
    let codex = crate::launch::codex::LaunchHome::reserve(
        stage.definition, stage.mode, stage.state,
        &crate::launch::user_home()?.join(".codex"), stage.agentpack,
    )?;
    let scratch =
        tempfile::tempdir_in(stage.root).map_err(|error| super::io_error(stage.root, error))?;
    let overlay = scratch.path().join("skills-overlay");
    let mut servers = std::collections::BTreeMap::new();
    render_packages(
        stage.definition,
        authored_workspace,
        stage.mode,
        Output::ModeOverlay(&overlay, stage.root, codex.root()),
        pm,
        None,
        manifest,
        Some(lock),
        Some(&mut servers),
        || Ok(()),
    )?;
    let project_mcp = project.as_ref().and_then(|manifest| manifest.mcp.as_ref());
    crate::cli::definition::mcp::merge_project(&mut servers, authored_workspace, project_mcp.unwrap_or(&serde_json::Value::Null));
    servers.retain(|name, _| selected.allows("mcp:", name));
    let mut trees = super::mcp::Trees::new(stage.root);
    if !servers.is_empty() {
        let lock = read_lock(pm, Some(lock))?;
        for (name, entry) in &mut servers {
            if let Some(server) =
                super::mcp::pin(name, &entry.server, &lock.mcp_servers, Some(&mut trees))?
            {
                entry.server = server;
            }
        }
        super::mcp_stage::resolve_plugin_paths(pm, &mut servers, &lock, selected, stage.definition, stage.root)?;
    }
    let mcp = crate::launch::mcp::bindings::apply(stage.agentpack, stage.state, servers, project_mcp)?;
    let harnesses = stage.write(pm, &overlay, mcp.as_ref(), codex, |root, companions| {
        super::claude::write_companions(root, Some(companions)).map_err(super::super::launch_error)
    })?;
    trees.write(None)?;
    drop(scratch);
    let (_, claude) = harnesses.roots.iter()
        .find(|(target, _)| *target == "claude")
        .unwrap();
    if let Some(authored) = &authored {
        authored.write(claude, selected, authored_workspace != stage.workspace, ejected_files)?;
    }
    super::authored::write_named(pm, stage.workspace, claude, selected, "claude")?;
    for (target, (source, before)) in ["claude", "codex"].into_iter().zip(guides.into_iter().zip(guide_inputs)) {
        let (_, bundle) = harnesses.roots.iter().find(|(name, _)| *name == target).unwrap();
        super::authored::link_guidance(source.as_deref(), bundle)?;
        if source.as_deref().map(super::document).transpose()? != before {
            return Err(super::rejected("authored guidance changed during staging"));
        }
    }
    let project_agents = if stage.definition == stage.workspace {
        authored_workspace
    } else {
        stage.definition
    }.join(".agents");
    write_inventory(
        pm,
        &project_agents,
        stage.root,
        harnesses
            .roots
            .iter()
            .map(|(target, path)| (*target, path.as_path())),
    )?;
    super::check_dot_agents(authored_workspace)?;
    super::authored::validate_input(authored.as_ref(), pm, &authored_root)?;
    super::authored::validate_input(rules.as_ref(), pm, &rule_root)?;
    Ok(harnesses)
}

fn restore_package(
    pm: &mut Handle,
    home: &Path,
    cache: &Path,
    package: &super::Package,
    repair: bool,
) -> Result<(), Error> {
    super::validate_cache_key(package)?;
    let slot = cache.join(&package.cache_key);
    let mut previous = None;
    let replace = match slot.symlink_metadata() {
        Ok(info) if info.is_dir() => {
            let mut entries = fs::read_dir(&slot).map_err(|error| super::io_error(&slot, error))?;
            if entries
                .next()
                .transpose()
                .map_err(|error| super::io_error(&slot, error))?
                .is_some()
            {
                if !repair {
                    return Ok(());
                }
                let (status, []) = pm.invoke::<0>(
                    OP_PM_CACHE_VERIFY,
                    &[
                        slot.as_os_str().as_encoded_bytes(),
                        package.content_hash.as_bytes(),
                    ],
                    0,
                )?;
                match status {
                    ERR_OK => return Ok(()),
                    crate::pm::ERR_CACHE_MISMATCH => {
                        previous = Some(super::digest(pm, slot.as_os_str().as_encoded_bytes())?)
                    }
                    _ => {
                        return Err(rejected(format!(
                            "cannot verify cached {} (PM status {status})",
                            package.module
                        )))
                    }
                }
            }
            true
        }
        Ok(_) => {
            return Err(rejected(format!(
                "cache entry {} is not a directory",
                slot.display()
            )))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(super::io_error(&slot, error)),
    };
    if package.url.starts_with("file://") || package.owner == "path" {
        let source = super::local_source(package)?;
        let files = super::list_files(pm, &source)?;
        super::check_local_files(package, &files)?;
        let input = super::Input {
            package,
            source,
            files,
            stage: false,
            restore: true,
        };
        let prepared =
            tempfile::tempdir_in(cache).map_err(|error| super::io_error(cache, error))?;
        super::copy_input(&input, prepared.path())?;
        super::prepare_local(pm, prepared.path(), package)?;
        if replace {
            github::replace_cache_tree(prepared.path(), &slot)?;
        } else if let Err(error) =
            renameat_with(CWD, prepared.path(), CWD, &slot, RenameFlags::NOREPLACE)
        {
            if error != rustix::io::Errno::EXIST {
                return Err(super::io_error(&slot, error.into()));
            }
            super::verify(pm, &slot, &package.content_hash)?;
        }
        if let Some(previous) = previous {
            return github::record_repair(home, package, &previous).map_err(Into::into);
        }
    } else {
        github::restore_pinned(pm, home, package, replace)?;
    }
    github::record_restored(home, package)?;
    Ok(())
}

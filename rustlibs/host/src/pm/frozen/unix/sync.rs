use super::{
    check_dot_agents, check_pins, decode_manifest, document, generation::Builder,
    launch::write_inventory, launch_state, publication, read_lock, rejected, required_document,
    staging_profile, sync_with_pm, unsupported, Error,
};
use crate::{launch::staging::ModeStage, libraries::Handle, pm::frozen::Output};
use std::path::Path;

pub(in crate::pm::frozen) fn synchronize(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    frozen: bool,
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
    staging_profile(workspace, manifest.as_ref(), &lock, mode, false)?;
    if !frozen
        && manifest
            .as_ref()
            .is_some_and(|manifest| !manifest.dependencies.is_empty())
    {
        crate::cli::definition::resolve_launch_dependencies(
            pm,
            &builder.home,
            definition,
            manifest_bytes.as_deref().unwrap(),
        )?;
        let written = required_document(&lock_path)?;
        lock = read_lock(pm, Some(&written))?;
        lock_bytes = Some(written);
        check_pins(pm, &lock.packages)?;
        staging_profile(workspace, manifest.as_ref(), &lock, mode, false)?;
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
    if plugins != 0 {
        return Err(unsupported("target-specific frozen plugin projection"));
    }
    let cache = builder.home.join("cache");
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
        let stage = ModeStage {
            definition,
            workspace,
            mode,
            state: &builder.state,
            root,
            agentpack: &builder.home,
        };
        let scratch = tempfile::tempdir_in(root).map_err(|error| super::io_error(root, error))?;
        let overlay = scratch.path().join("skills-overlay");
        sync_with_pm(definition, workspace, mode, Output::Overlay(&overlay), pm)?;
        let mut harnesses = stage.write(pm, &overlay, |root, companions| {
            super::claude::write_companions(root, Some(companions))
                .map_err(super::super::launch_error)
        })?;
        drop(scratch);
        write_inventory(
            pm,
            workspace,
            root,
            harnesses
                .roots
                .iter()
                .map(|(target, path)| (*target, path.as_path())),
        )?;
        if document(&manifest_path)? != manifest_bytes
            || document(&lock_path)? != lock_bytes
            || launch_state::cache_stamp(&cache, &lock.packages)? != stamp
        {
            return Err(rejected(
                "project definition or cache changed during staging",
            ));
        }
        if !strict_external {
            crate::launch::cursor::clear_overlay(&builder.state, workspace)?;
        }
        let published =
            publication::publish_generation(&builder, root, &[], || harnesses.publish_codex(root));
        if published.is_ok() || referenced() {
            harnesses.retain_grok();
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

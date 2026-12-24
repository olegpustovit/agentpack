use super::{
    add_global, check_dot_agents, check_pins, decode_manifest, document, fsops, generation::Builder,
    io_error, launch::write_inventory, launch_state, publication, read_lock, rejected, render_packages,
    required_document, staging_profile, Error,
};
use crate::cli::definition::{github, package::{Staging, staged_drift}};
use crate::{
    launch::staging::{HarnessLibraries, ModeStage, StagedHarnesses},
    libraries::Handle,
    pm::frozen::{Output, SyncOptions},
};
use ap_abi::{ERR_OK, OP_PM_DIGEST};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, io, path::{Path, PathBuf}};

pub(in crate::pm::frozen) fn synchronize(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    options: SyncOptions,
) -> Result<(usize, usize, usize), Error> {
    let _ignore = options.strict_external.then(crate::launch::global::ignore);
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
    if options.allow_unverified
        && crate::cli::definition::package::require_verified()
        && lock.packages.iter().any(|package| package.content_hash.is_empty())
    {
        let bytes = lock_bytes.as_deref().ok_or_else(|| rejected(format!("missing {}", lock_path.display())))?;
        let text = std::str::from_utf8(bytes).map_err(|_| rejected("pack.lock must be UTF-8"))?;
        let lock = crate::cli::definition::lock::load_text(pm, &lock_path, text)
            .map_err(|error| rejected(error.message))?;
        crate::cli::definition::package::check_unverified(&lock, definition)?;
    }
    staging_profile(workspace, manifest.as_ref(), &lock, mode, true, options.allow_unverified)?;
    let mut client = github::Client::new(&builder.home);
    if !options.frozen
        && manifest
            .as_ref()
            .is_some_and(|manifest| !manifest.dependencies.is_empty())
    {
        crate::cli::definition::resolve_staging_dependencies(
            pm,
            &builder.home,
            definition,
            workspace,
            manifest_bytes.as_deref().unwrap(),
            options.refresh,
            options.repair,
            &mut client,
        )?;
        let written = required_document(&lock_path)?;
        lock = read_lock(pm, Some(&written))?;
        lock_bytes = Some(written);
        check_pins(pm, &lock.packages)?;
        staging_profile(workspace, manifest.as_ref(), &lock, mode, true, true)?;
    }
    if lock_bytes.is_none() {
        return Err(rejected(format!("missing {}", lock_path.display())));
    }
    if manifest.as_ref().and_then(|manifest| manifest.modes.get(mode)).is_some_and(|mode| {
        mode.enable.iter().chain(&mode.disable).any(|selector| selector.trim().starts_with("mcp:"))
    }) {
        let text = std::str::from_utf8(manifest_bytes.as_deref().unwrap()).map_err(|_| rejected("agentpack.toml must be UTF-8"))?;
        let project = crate::cli::definition::decode_manifest(pm, text, crate::cli::definition::base(definition))?;
        let lock_text = std::str::from_utf8(lock_bytes.as_deref().unwrap()).map_err(|_| rejected("pack.lock must be UTF-8"))?;
        let selected_lock = crate::cli::definition::lock::load_text(pm, &lock_path, lock_text).map_err(|error| rejected(error.message))?;
        crate::cli::definition::mode::validate_selectors(&project, Some(&selected_lock), workspace, &builder.home, mode)?;
    }
    let skills = lock
        .packages
        .iter()
        .filter(|package| package.kind == "skill")
        .count();
    let plugins = lock.packages.len() - skills;
    let cache = builder.home.join("cache");
    let mut unverified = if options.allow_unverified && lock.packages.iter().any(|package| package.content_hash.is_empty()) {
        let bytes = lock_bytes.as_deref().unwrap();
        let text = std::str::from_utf8(bytes).map_err(|_| rejected("pack.lock must be UTF-8"))?;
        let lock = crate::cli::definition::lock::load_text(pm, &lock_path, text).map_err(|error| rejected(error.message))?;
        crate::cli::definition::package::check_unverified(&lock, definition)?;
        Some(lock)
    } else {
        staging_profile(workspace, manifest.as_ref(), &lock, mode, true, options.allow_unverified)?;
        None
    };
    let repair = options.repair && !options.frozen;
    restore_packages(pm, &builder.home, &lock.packages, repair, &mut client)?;
    super::admit_global(pm, &builder.home, workspace, repair);
    // As at launch, a global item that cannot be staged is skipped, not an error.
    crate::launch::global::isolate(&builder.home, workspace, || {
        // What gets staged: the project's packages and the global ones that apply here.
        let mut staging = read_lock(pm, lock_bytes.as_deref())?;
        let global_digest = || crate::launch::global::load(&builder.home, workspace).digest;
        let global = global_digest();
        add_global(&mut staging, workspace)?;
        check_pins(pm, &staging.packages)?;
        let mut report = || -> Result<_, Error> {
            let entries = if options.count_cache_entries { client.entry_count()? } else { 0 };
            Ok((skills, plugins, entries))
        };
        // Pin the bytes for this publication without recording hashes in the user's lock.
        let staged_lock = if let Some(lock) = unverified.as_mut() {
            for package in lock.packages.iter_mut().filter(|package| package.content_hash.is_empty()) {
                super::validate_cache_key(package)?;
                package.content_hash = super::digest(pm, cache.join(&package.cache_key).as_os_str().as_encoded_bytes())?;
            }
            Some(lock.encode())
        } else {
            None
        };
        let current = Staging::read(&builder.state, &component)?;
        let changes = staged_drift(pm, &current, &builder.state, definition, mode, "", false)?;
        let stamp = launch_state::cache_stamp(&cache, &staging.packages)?;
        let synced_name = format!("synced-{component}.json");
        let context = ModeStage {
            definition,
            workspace,
            mode,
            state: &builder.state,
            root: &current.generation,
            agentpack: &builder.home,
        };
        let materialization = |root| super::provenance::full_materialization(
            &builder.home, &builder.state, definition, workspace, root, mode,
        ).map_err(rejected);
        let inputs_unchanged = || -> Result<bool, Error> {
            Ok(document(&manifest_path)? == manifest_bytes && document(&lock_path)? == lock_bytes
                && global_digest() == global
                && launch_state::cache_stamp(&cache, &staging.packages)? == stamp)
        };
        if options.reuse && !options.frozen && options.ejected_files.is_empty()
            && changes.as_ref().is_some_and(Vec::is_empty)
            && staging.packages.iter().all(|package| !package.content_hash.is_empty())
            && !super::exists(&current.generation.join(".rebuild.json"))?
        {
            if let Some(recorded) = publication::private_record(&builder.state.join(&synced_name), builder.owner)? {
                let digest = materialization(&current.generation)?;
                if recorded == synced_record(&context, &digest, options.strict_external)?
                    && staged_drift(pm, &current, &builder.state, definition, mode, "", true)?.is_some_and(|drift| drift.is_empty())
                {
                    for package in &staging.packages {
                        crate::cli::definition::package::verify(pm, &builder.home, package)?;
                    }
                    if inputs_unchanged()?
                        && recorded == synced_record(&context, &materialization(&current.generation)?, options.strict_external)?
                    {
                        builder.tidy("sync", std::time::Duration::from_millis(200), false);
                        return report();
                    }
                    return Err(rejected("project definition or cache changed during staging verification"));
                }
            }
        }
        let reservation = builder.reserve()?;
        let root = &reservation.root;
        let pointer = builder.pointer();
        let referenced = || {
            super::generation::named_by_record(&builder.state, root, &component).unwrap_or(true)
                || super::exists(&pointer).unwrap_or(true)
                && super::generation::read_pointer_file(&pointer, builder.owner, &component)
                    .map_or(true, |name| {
                        root.file_name().is_some_and(|root| root == name.as_str())
                    })
        };
        let result = (|| {
            let context = ModeStage { root, ..context };
            let mut harnesses = stage_mode(
                pm,
                &context,
                workspace,
                manifest_bytes.as_deref(),
                staged_lock.as_deref().map(str::as_bytes).unwrap_or_else(|| lock_bytes.as_deref().unwrap()),
                &options.ejected_files,
            )?;
            if !inputs_unchanged()? {
                return Err(rejected(
                    "project definition or cache changed during staging",
                ));
            }
            let cursor = (!options.strict_external)
                .then(|| crate::launch::cursor::Overlay::install(None, &builder.state, workspace))
                .transpose()?;
            let digest = materialization(root)?;
            let synced = options.ejected_files.is_empty()
                .then(|| synced_record(&context, &digest, options.strict_external)).transpose()?;
            let materialized = serde_json::to_string(&super::provenance::Materialized { digest })
                .map_err(|error| rejected(error.to_string()))?;
            let name = format!("materialized-{}.json", builder.component);
            let mut records = vec![(name.as_str(), materialized.as_str())];
            if let Some(synced) = &synced {
                records.push((&synced_name, synced));
            }
            let published = publication::publish_generation(&builder, root, &records, || {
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
        drop(current);
        if let Err(error) = result {
            if !referenced() {
                reservation.discard()?;
            }
            return Err(error);
        }
        if let Some(changes) = changes.filter(|changes| !changes.is_empty()) {
            let mut shown: Vec<_> = changes.iter().take(5).map(|change| {
                let (kind, path) = change.split_once(' ').unwrap();
                format!("{kind} {}", path.trim_start())
            }).collect();
            if changes.len() > shown.len() {
                shown.push(format!("and {} more", changes.len() - shown.len()));
            }
            eprintln!("warning: {} staged file(s) changed since the last sync and were replaced from the verified cache: {}", changes.len(), shown.join("; "));
        }
        #[cfg(unix)]
        super::leftovers::mark(definition, &builder, "sync");
        builder.tidy("sync", std::time::Duration::from_millis(200), true);
        report()
    })
}

fn synced_record(stage: &ModeStage<'_>, digest: &str, strict_external: bool) -> Result<String, Error> {
    use crate::launch::staging::collisions::{Collisions, user_roots};
    let executable = std::env::current_exe().map_err(|error| io_error(stage.definition, error))?;
    let executable = launch_state::executable_stamp(&executable)?;
    let mut pins = vec![stage.agentpack.join("libs.lock")];
    pins.extend(crate::install_roots().map_err(|error| io_error(stage.definition, error))?
        .iter().map(|root| root.join("release-manifest.json")));
    let mut extra = Sha256::new();
    extra.update(super::provenance::fingerprint_files(&pins).map_err(|error| io_error(stage.definition, error))?);
    extra.update([u8::from(strict_external), u8::from(std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() == Some("0".as_ref()))]);
    for harness in super::HARNESSES.iter().filter(|harness| !user_roots(harness.target()).is_empty()) {
        Collisions::read(stage.workspace, harness.target(), &BTreeSet::new())
            .map_err(|error| io_error(stage.workspace, error))?.update_stamp(&mut extra);
    }
    extra.update(required_document(&stage.root.join(".staged.json"))?);
    let extra = super::provenance::hex(&extra.finalize());
    launch_state::encode_digest(&format!("{digest}\0{executable}\0{extra}"), stage.root)
}

pub(crate) fn verify_selected_skills(
    pm: &mut Handle,
    home: &Path,
    state: &Path,
    workspace: &Path,
    mode: &str,
    staging: &crate::cli::definition::package::Staging,
    selected: Option<&serde_json::Value>,
    lock: &[u8],
) -> Result<(), String> {
    let lock = read_lock(pm, Some(lock)).map_err(crate::pm::frozen::launch_error)?;
    let selected: Option<super::ModeDefinition> = selected.cloned().map(serde_json::from_value)
        .transpose().map_err(|error| error.to_string())?;
    let selected = super::Selection::new(selected.as_ref())?;
    let flags = super::overlay(pm, &lock).map_err(crate::pm::frozen::launch_error)?;
    let component = crate::cli::definition::mode_component(mode);
    let marker = Path::new("SKILL.md");
    let user_home = std::env::var_os("HOME").map(PathBuf::from);
    for (package, flags) in lock.packages.iter().zip(flags) {
        if package.kind != "skill" || flags != 0
            || !selected.package(&package.module, "SKILL.md")
            || super::validate_cache_key(package).is_err()
            || !home.join("cache").join(&package.cache_key).join(marker).is_file()
        {
            continue;
        }
        let folder = super::skill_folder(package).map_err(crate::pm::frozen::launch_error)?;
        for harness in &crate::launch::registry::HARNESSES {
            let target = harness.target();
            let path = staging.harness_root(state, &component, target)?.join("skills").join(&folder).join(marker);
            if path.is_file() {
                continue;
            }
            let native = |root: &Path, marker: bool| {
                crate::cli::definition::package::skill_names(root, marker)
                    .is_ok_and(|names| names.contains(&folder.to_lowercase()))
            };
            if user_home.as_ref().is_some_and(|home| {
                matches!(target, "claude" | "grok") && native(&home.join(".claude/skills"), false)
                    || target == "grok" && native(&home.join(".grok/skills"), false)
            })
                || target == "claude" && native(&workspace.join(".claude/skills"), true)
            {
                continue;
            }
            return Err(format!("{target} staging missing skill SKILL.md {}", path.display()));
        }
    }
    Ok(())
}

pub(super) fn stage_mode(
    pm: &mut Handle,
    stage: &ModeStage<'_>,
    authored_workspace: &Path,
    manifest: Option<&[u8]>,
    lock: &[u8],
    ejected_files: &BTreeSet<PathBuf>,
) -> Result<StagedHarnesses, Error> {
    let authored = super::authored::Authored::read(pm, authored_workspace)?;
    let codex = crate::launch::codex::LaunchHome::reserve(
        stage.definition, stage.mode, stage.state,
        &crate::launch::user_home()?.join(".codex"), stage.agentpack,
    )?;
    let scratch =
        tempfile::tempdir_in(stage.root).map_err(|error| super::io_error(stage.root, error))?;
    let overlay = scratch.path().join("skills-overlay");
    let mut servers = std::collections::BTreeMap::new();
    let mut libraries = HarnessLibraries::default();
    render_packages(
        stage.definition,
        authored_workspace,
        stage.workspace,
        stage.mode,
        Output::ModeOverlay(&overlay, stage.root, codex.root()),
        pm,
        None,
        manifest,
        Some(lock),
        Some(&mut servers),
        Some((&authored, ejected_files)),
        &mut libraries,
        || Ok(()),
    )?;
    let project = manifest
        .map(|bytes| decode_manifest(pm, bytes, stage.definition))
        .transpose()?;
    let selected = super::Selection::new(
        project.as_ref().and_then(|manifest| manifest.modes.get(stage.mode)),
    ).map_err(rejected)?;
    let project_mcp = project.as_ref().and_then(|manifest| manifest.mcp.as_ref());
    let mut lock = read_lock(pm, Some(lock))?;
    super::add_cached_global(&mut lock, stage.workspace)?;
    let mut servers = super::mcp_stage::finish(servers, authored.mcp().as_ref(), project.as_ref(), &selected, &lock);
    let mut trees = super::mcp::Trees::new(stage.root);
    if !servers.is_empty() {
        for (name, entry) in &mut servers {
            if let Some(server) = super::mcp::pin(name, &entry.server, &lock.mcp_servers, Some(&mut trees))? {
                entry.server = server;
            }
        }
        super::mcp_stage::resolve_plugin_paths(pm, &mut servers, &lock, &selected, stage.definition, stage.root)?;
    }
    let mcp = crate::launch::mcp::bindings::apply(stage.agentpack, stage.state, servers, project_mcp)?;
    if let Some(config) = authored.codex_input("config.toml", &selected, ejected_files)? {
        let root = overlay.join(crate::launch::staging::MODE_ARTIFACTS).join("codex");
        fs::create_dir_all(&root).map_err(|error| super::io_error(&root, error))?;
        crate::launch::files::write_private(&root.join("config.toml"), &config)?;
    }
    if let Some(seed) = authored.codex_input("hooks.json", &selected, ejected_files)? {
        let path = overlay.join(crate::launch::staging::MODE_HOOKS).join("codex/hooks.json");
        crate::launch::codex::merge_seeded_hooks(libraries.load("codex")?, &path, &seed, path.is_file())?;
    }
    let skills = super::list_files(pm, &overlay)?.into_iter()
        .filter(|path| path.starts_with("skills") && path.components().count() == 3 && path.ends_with("SKILL.md"))
        .collect::<Vec<_>>();
    let harnesses = stage.write(pm, &overlay, mcp.as_ref(), &skills, codex, &mut libraries, |root, companions| {
        super::claude::write_companions(root, Some(companions)).map_err(super::super::launch_error)
    })?;
    trees.write(None)?;
    drop(scratch);
    use crate::launch::staging::collisions::{Collisions, user_roots};
    let mut collision_inputs = Vec::new();
    for (target, root) in &harnesses.roots {
        authored.write(authored_workspace, target, root, authored_workspace != stage.workspace, &selected, ejected_files)?;
        if !user_roots(target).is_empty() {
            let native = Collisions::read(stage.workspace, target, ejected_files).map_err(|error| io_error(stage.workspace, error))?;
            native.apply(root, target).map_err(|error| io_error(root, error))?;
            collision_inputs.push((*target, native));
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
    authored.validate(pm, authored_workspace)?;
    for (target, before) in collision_inputs {
        if before != Collisions::read(stage.workspace, target, ejected_files).map_err(|error| io_error(stage.workspace, error))? {
            return Err(rejected("native artifacts changed during staging"));
        }
    }
    Ok(harnesses)
}

pub(crate) fn restore_locked_cache(
    pm: &mut Handle,
    home: &Path,
    lock_bytes: &[u8],
    repair: bool,
) -> Result<(), String> {
    let mut restore = || -> Result<(), Error> {
        let lock = read_lock(pm, Some(lock_bytes))?;
        check_pins(pm, &lock.packages)?;
        restore_packages(pm, home, &lock.packages, repair, &mut github::Client::new(home))
    };
    restore().map_err(super::super::launch_error)
}

pub(super) fn restore_packages(
    pm: &mut Handle,
    home: &Path,
    packages: &[super::Package],
    repair: bool,
    client: &mut github::Client<'_>,
) -> Result<(), Error> {
    if packages.is_empty() { return Ok(()); }
    let cache = home.join("cache");
    fsops::create_private_dir(&cache, true).map_err(|error| super::io_error(&cache, error))?;
    super::generation::private_dir(&cache, fsops::owner())?;
    for package in packages.iter().filter(|package| !package.cache_key.is_empty()) {
        restore_package(pm, &cache, package, repair, client)?;
    }
    Ok(())
}

fn restore_package(
    pm: &mut Handle,
    cache: &Path,
    package: &super::Package,
    repair: bool,
    client: &mut github::Client<'_>,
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
                if !repair || package.content_hash.is_empty() {
                    return Ok(());
                }
                let (status, [digest]) = pm.invoke(
                    OP_PM_DIGEST,
                    &[slot.as_os_str().as_encoded_bytes()],
                    crate::pm::DIGEST_LENGTH,
                )?;
                if status != ERR_OK {
                    return Err(rejected(format!(
                        "cannot verify cached {} (PM status {status})",
                        package.module
                    )));
                }
                if digest == package.content_hash.as_bytes() {
                    return Ok(());
                }
                previous = Some(String::from_utf8(digest).ok()
                    .filter(|value| crate::pm::valid_digest(value))
                    .ok_or_else(|| rejected("native PM returned an invalid digest"))?);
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
        let files = crate::cli::definition::package::path_package_files(&source)?
            .into_iter()
            .map(|path| path.strip_prefix(&source).expect("walker remains inside source").to_owned())
            .collect();
        let input = super::Input {
            package,
            source,
            files,
            stage: false,
            restore: true,
        };
        let prepared =
            tempfile::tempdir_in(cache).map_err(|error| super::io_error(cache, error))?;
        super::prepare_snapshot(pm, &input, prepared.path())?;
        if replace {
            github::replace_cache_tree(prepared.path(), &slot)?;
        } else if let Err(error) =
            fsops::rename_noreplace(prepared.path(), &slot)
        {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(super::io_error(&slot, error.into()));
            }
            if !package.content_hash.is_empty() {
                super::verify(pm, &slot, &package.content_hash)?;
            }
        }
        if let Some(previous) = previous {
            return client.record_repair(package, &previous).map_err(Into::into);
        }
    } else {
        client.restore_pinned(pm, package, replace)?;
    }
    client.record_restored(package)?;
    Ok(())
}

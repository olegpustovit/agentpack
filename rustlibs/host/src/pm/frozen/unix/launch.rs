use crate::launch::mcp::take_native_config;
use crate::launch::managed::TARGET as MANAGED;
use super::{
    Error, check_pins, decode_manifest, document, fsops, generation::Builder, io_error, launch_state,
    libraries, provenance, publication, rejected,
};
use ap_abi::{ERR_OK, OP_PM_STAGED_MANIFEST};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) struct Prepared {
    pub root: PathBuf,
    pub warm: bool,
    pub stamp: String,
    _lease: crate::launch::files::LockedFile,
}

const BUNDLE: &str = "plugins/agentpack-bundle";

pub(in crate::pm::frozen) fn prepare_managed(
    project: &Path,
    workspace: &Path,
    mode: &str,
) -> Result<Prepared, Error> {
    prepare_target(
        project, workspace, mode, true, MANAGED, MANAGED, &[], &[],
        |root, _| Ok(root.symlink_metadata().is_ok_and(|info| info.is_dir())),
        |root, _, pm| {
            super::sync_with_pm(
                project, workspace, mode, super::super::Output::LaunchOverlay(root, MANAGED), pm,
            )?;
            Ok((root.to_owned(), ()))
        },
        |()| Ok(()),
    )
}

pub(in crate::pm::frozen) fn prepare(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    companions: &[u8],
    mut render_mcp: impl FnMut(&Path, &serde_json::Value) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        workspace,
        mode,
        strict_external,
        "claude",
        BUNDLE,
        &[],
        &[".claude-plugin/plugin.json", "agentpack-settings.json"],
        |bundle, _| Ok(claude_bundle_only(bundle)),
        |bundle, _, pm| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::ClaudeLaunch(bundle, companions),
                pm,
            )?;
            if let Some(mcp) = take_native_config(bundle)? {
                render_mcp(bundle, &mcp)?;
            }
            Ok((bundle.to_owned(), ()))
        },
        |()| Ok(()),
    )
}

fn claude_bundle_only(bundle: &Path) -> bool {
    let read = || -> std::io::Result<bool> {
        for sibling in fs::read_dir(bundle.parent().unwrap())? {
            let sibling = sibling?;
            let path = sibling.path();
            if path != bundle
                && sibling.file_type()?.is_dir()
                && path.join(".claude-plugin/plugin.json").exists()
            {
                return Ok(false);
            }
        }
        Ok(true)
    };
    read().unwrap_or(false)
}

pub(in crate::pm::frozen) fn prepare_omp(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[PathBuf],
    mut render: impl FnMut(&Path, Option<&serde_json::Value>) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        workspace,
        mode,
        strict_external,
        "omp",
        "omp",
        inherited,
        &[".claude-plugin/plugin.json", ".omp-plugin/plugin.json"],
        |_, _| Ok(true),
        |root, _, pm| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "omp"),
                pm,
            )?;
            render(root, take_native_config(root)?.as_ref())?;
            Ok((root.to_owned(), ()))
        },
        |()| Ok(()),
    )
}

pub(in crate::pm::frozen) fn prepare_agy<T>(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    mut render: impl FnMut(&Path, &Path, Option<&serde_json::Value>) -> Result<T, String>,
    finish: impl FnMut(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        workspace,
        mode,
        strict_external,
        "agy",
        "agy/agentpack-bundle",
        inherited,
        &["plugin.json"],
        verify,
        |root, state, pm| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "agy"),
                pm,
            )?;
            Ok((root.to_owned(), render(root, state, take_native_config(root)?.as_ref())?))
        },
        finish,
    )
}

pub(in crate::pm::frozen) fn prepare_codex<T>(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    mut render: impl FnMut(
        &Path,
        &Path,
        &mut crate::libraries::Handle,
    ) -> Result<(PathBuf, T), String>,
    finish: impl FnMut(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        workspace,
        mode,
        strict_external,
        "codex",
        "codex-home",
        inherited,
        &[],
        verify,
        |root, state, pm| {
            Ok(render(root, state, pm)?)
        },
        finish,
    )
}

pub(in crate::pm::frozen) fn prepare_grok<T>(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    mut render: impl FnMut(&Path, &Path, Option<&serde_json::Value>) -> Result<T, String>,
    finish: impl FnMut(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        workspace,
        mode,
        strict_external,
        "grok",
        "grok/agentpack-bundle",
        inherited,
        &["plugin.json"],
        verify,
        |root, state, pm| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "grok"),
                pm,
            )?;
            Ok((root.to_owned(), render(root, state, take_native_config(root)?.as_ref())?))
        },
        finish,
    )
}

pub(in crate::pm::frozen) fn prepare_cursor(
    project: &Path,
    workspace: &Path,
    mode: &str,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    mut render: impl FnMut(&Path, &mut crate::libraries::Handle, Option<&serde_json::Value>) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        workspace,
        mode,
        false,
        "cursor",
        "cursor/agentpack-bundle",
        inherited,
        &[".cursor-plugin/plugin.json"],
        verify,
        |root, _, pm| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "cursor"),
                pm,
            )?;
            render(root, pm, take_native_config(root)?.as_ref())?;
            Ok((root.to_owned(), ()))
        },
        |()| Ok(()),
    )
}

pub(in crate::pm::frozen) fn prepare_opencode(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path) -> bool,
    mut render: impl FnMut(&Path, Option<&serde_json::Value>) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        workspace,
        mode,
        strict_external,
        "opencode",
        "opencode",
        inherited,
        &[],
        |root, _| Ok(verify(root)),
        |root, _, pm| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "opencode"),
                pm,
            )?;
            render(root, take_native_config(root)?.as_ref())?;
            Ok((root.to_owned(), ()))
        },
        |()| Ok(()),
    )
}

fn prepare_target<T>(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    target: &str,
    bundle: &str,
    inherited: &[PathBuf],
    required: &[&str],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    mut stage: impl FnMut(
        &Path,
        &Path,
        &mut crate::libraries::Handle,
    ) -> Result<(PathBuf, T), Error>,
    mut finish: impl FnMut(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    let component = crate::cli::definition::mode_component(mode);
    let builder = Builder::open_launch(project, &component)?;
    let target_component = crate::cli::definition::mode_component(target);
    let record = &format!("launch-sync-{component}.{target_component}.state");
    let cursor = builder.state.join("cursor-overlay.manifest");
    let active_cursor = match (target != MANAGED).then(|| cursor.symlink_metadata()).transpose() {
        Ok(Some(info)) if !info.is_file() => return Err(rejected("invalid Cursor overlay manifest")),
        Ok(Some(info)) => info.len() != 0,
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(io_error(&cursor, error));
        }
        _ => false,
    };
    let executable = crate::program().map_err(|error| rejected(error.to_string()))?;
    let mut raw_lock = document(&project.join("pack.lock"))?;
    let raw_manifest = document(&project.join("agentpack.toml"))?;
    super::check_dot_agents(workspace)?;
    let cache = builder.home.join("cache");
    let executable = launch_state::executable_stamp(&executable)?;
    let launch_stamp = |staged: &str, cache: &str, root: &Path| {
        let stamp = launch_state::digest(staged, cache, &executable);
        if target == MANAGED {
            launch_state::managed_stamp(root, &stamp)
        } else {
            Ok(stamp)
        }
    };
    let records_for = |root: &Path, stamp: &str| {
        let (staged, digest) = provenance::fingerprints_for(
            &builder.home,
            &builder.state,
            project,
            workspace,
            root,
            mode,
            target,
            inherited,
        )
        .map_err(rejected)?;
        let stamp = launch_stamp(&staged, stamp, root)?;
        let launch = launch_state::encode_digest(&stamp, root)?;
        let materialized = serde_json::to_string(&provenance::Materialized { digest })
            .map_err(|error| rejected(error.to_string()))?;
        Ok::<_, Error>((materialized, launch, stamp))
    };
    let saved = publication::private_record(&builder.state.join(record), builder.owner)?;
    if let Some((saved, root)) = saved.as_deref().and_then(|saved| {
        publication::recorded_root(saved, &builder.modes, &component).map(|root| (saved, root))
    }) {
        // A matching launch record binds these exact input bytes to a previously checked lock.
        // Decode only the metadata needed to check the cache, before loading the PM library.
        let packages = launch_state::lock_metadata(raw_lock.as_deref()).ok().and_then(|mut lock| {
            super::add_global(&mut lock, workspace).ok()?;
            Some(lock)
        });
        if let (Some(packages), Some(lease)) = (packages, builder.lease(&root)?) {
            if let Ok(stamp) = launch_state::cache_stamp(&cache, &packages.packages) {
                let staged = provenance::staged_for(
                    &builder.home,
                    &builder.state,
                    project,
                    workspace,
                    &root,
                    mode,
                    target,
                    inherited,
                )
                .map_err(rejected)?;
                if let Ok(stamp) = launch_stamp(&staged, &stamp, &root) {
                    let expected = launch_state::encode_digest(&stamp, &root)?;
                    if (!active_cursor || target == "cursor" || strict_external)
                        && saved == expected
                        && document(&project.join("pack.lock"))? == raw_lock
                        && document(&project.join("agentpack.toml"))? == raw_manifest
                        && root
                            .join(".staged.json")
                            .symlink_metadata()
                            .is_ok_and(|info| info.is_file())
                        && required.iter().all(|path| {
                            root.join(bundle)
                                .join(path)
                                .symlink_metadata()
                                .is_ok_and(|info| info.is_file())
                        })
                        && (!(matches!(target, "agy" | "cursor") || active_cursor)
                            || (super::exists(&builder.pointer())?
                                && super::generation::read_pointer_file(&builder.pointer(), builder.owner, &component)?
                                    == root.file_name().unwrap().to_string_lossy()))
                        && verify(&root.join(bundle), &builder.state)?
                    {
                        if enabled("AGENTPACK_FULL_VERIFY") {
                            let mut pm = libraries::load_pinned("pm")?.allocate()?;
                            for entry in packages.packages.iter().filter(|entry| !entry.content_hash.is_empty()) {
                                super::verify(
                                    &mut pm,
                                    &cache.join(&entry.cache_key),
                                    &entry.content_hash,
                                )?;
                            }
                        }
                        super::check_unverified(project, &packages, true)?;
                        return Ok(Prepared {
                            root,
                            warm: true,
                            stamp,
                            _lease: lease,
                        });
                    }
                }
            }
        }
    }
    let mut pm = super::staging_pm()?;
    let mut lock = super::read_lock(&mut pm, raw_lock.as_deref())?;
    check_pins(&mut pm, &lock.packages)?;
    let manifest = raw_manifest
        .as_deref()
        .map(|bytes| decode_manifest(&mut pm, bytes, project))
        .transpose()?;
    super::staging_profile(workspace, manifest.as_ref(), &lock, mode, true, true)?;
    if manifest
        .as_ref()
        .is_some_and(|definition| !definition.dependencies.is_empty())
    {
        crate::cli::definition::resolve_staging_dependencies(
            &mut pm,
            &builder.home,
            project,
            workspace,
            raw_manifest.as_deref().unwrap(),
            false,
            false,
            &mut crate::cli::definition::github::Client::new(&builder.home),
        )?;
        raw_lock = document(&project.join("pack.lock"))?;
        lock = super::read_lock(&mut pm, raw_lock.as_deref())?;
        check_pins(&mut pm, &lock.packages)?;
        super::staging_profile(workspace, manifest.as_ref(), &lock, mode, true, true)?;
    }
    super::admit_global(&mut pm, &builder.home, workspace, false);
    crate::launch::global::isolate(&builder.home, workspace, || {
        let mut lock = super::read_lock(&mut pm, raw_lock.as_deref())?;
        let global_digest = || crate::launch::global::load(&builder.home, workspace).digest;
        let global = global_digest();
        super::add_global(&mut lock, workspace)?;
        check_pins(&mut pm, &lock.packages)?;
        let stamp = launch_state::cache_stamp(&cache, &lock.packages)?;
        super::check_unverified(project, &lock, true)?;
        let authored = super::authored::Authored::read(&mut pm, workspace)?;
        let workspace_guidance = workspace.join("AGENTS.md");
        let guidance = if target == MANAGED { document(&workspace_guidance)? } else { None };
        let reservation = builder.reserve()?;
        let result = (|| {
            let root = &reservation.root;
            let bundle = root.join(bundle);
            let parent = bundle.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            let (bundle, staged) = stage(&bundle, &builder.state, &mut pm)?;
            let selected = super::Selection::new(manifest.as_ref().and_then(|manifest| manifest.modes.get(mode))).map_err(rejected)?;
            let ejected_files = std::collections::BTreeSet::new();
            authored.write(workspace, target, &bundle, false, &selected, &ejected_files)?;
            use crate::launch::staging::collisions::Collisions;
            let native = Collisions::read(workspace, target, &ejected_files).map_err(|error| io_error(workspace, error))?;
            native.apply(&bundle, target).map_err(|error| io_error(&bundle, error))?;
            write_inventory(&mut pm, &project.join(".agents"), root, [(target, bundle.as_path())])?;
            authored.validate(&mut pm, workspace)?;
            if document(&project.join("pack.lock"))? != raw_lock
                || document(&project.join("agentpack.toml"))? != raw_manifest
                || launch_state::cache_stamp(&cache, &lock.packages)? != stamp
                || global_digest() != global
            {
                return Err(rejected(
                    "project definition or cache changed during staging",
                ));
            }
            let cursor_overlay = if target == "cursor" {
                Some(crate::launch::cursor::Overlay::install(Some(&bundle), &builder.state, workspace)?)
            } else if active_cursor && !strict_external {
                Some(crate::launch::cursor::Overlay::install(None, &builder.state, workspace)?)
            } else {
                None
            };
            let (materialized, launch, stamp) = records_for(root, &stamp)?;
            if target == MANAGED && document(&workspace_guidance)? != guidance {
                return Err(rejected("workspace instructions changed during staging"));
            }
            if native != Collisions::read(workspace, target, &ejected_files).map_err(|error| io_error(workspace, error))? {
                return Err(rejected("native artifacts changed during staging"));
            }
            if target == MANAGED {
                publication::publish_managed(&builder, root, record, &launch)?;
            } else if target == "codex" {
                finish(staged)?;
                publication::publish_target(&builder, root, target, record, &materialized, &launch)?;
            } else {
                if target == "claude" && mode == "default" {
                    publication::publish_launch(&builder, root, materialized, launch)?;
                } else {
                    publication::publish_target(
                        &builder,
                        root,
                        target,
                        record,
                        &materialized,
                        &launch,
                    )?;
                }
                finish(staged)?;
            }
            if let Some(overlay) = cursor_overlay {
                overlay.commit()?;
            }
            Ok(stamp)
        })();
        let stamp = match result {
            Ok(stamp) => stamp,
            Err(error) => {
                if !publication::referenced(&builder, &reservation.root, record) {
                    reservation.discard()?;
                }
                return Err(error);
            }
        };
        let (root, lease) = reservation.into_lease();
        #[cfg(unix)]
        super::leftovers::mark(project, &builder, target);
        builder.tidy(target, std::time::Duration::ZERO, true);
        Ok(Prepared {
            root,
            warm: false,
            stamp,
            _lease: lease,
        })
    })
}

pub(super) fn write_inventory<'a>(
    pm: &mut crate::libraries::Handle,
    project_agents: &Path,
    generation: &Path,
    roots: impl IntoIterator<Item = (&'a str, &'a Path)>,
) -> Result<(), Error> {
    let data = inventory(pm, project_agents, roots)?;
    let path = generation.join(".staged.json");
    fsops::create_file(&path, 0o644, true)
        .and_then(|mut file| file.write_all(&data))
        .map_err(|error| io_error(&path, error))
}

pub(super) fn inventory<'a>(
    pm: &mut crate::libraries::Handle,
    project_agents: &Path,
    roots: impl IntoIterator<Item = (&'a str, &'a Path)>,
) -> Result<Vec<u8>, Error> {
    let mut fields = Vec::new();
    for (target, root) in roots {
        super::nul_field(&mut fields, target)?;
        fields.extend_from_slice(root.as_os_str().as_encoded_bytes());
        fields.push(0);
    }
    let (status, [data]) = pm.invoke(
        OP_PM_STAGED_MANIFEST,
        &[project_agents.as_os_str().as_encoded_bytes(), &fields],
        super::MAX_WIRE,
    )?;
    if status != ERR_OK {
        return Err(rejected(format!("stage inventory: PM status {status}")));
    }
    Ok(data)
}

pub(super) fn enabled(name: &str) -> bool {
    matches!(
        std::env::var(name)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    )
}

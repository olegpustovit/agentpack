use super::{
    Error, check_pins, decode_manifest, document, generation::Builder, io_error, launch_state,
    libraries, provenance, publication, rejected,
};
use ap_abi::{ERR_OK, OP_PM_STAGED_MANIFEST};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

pub(crate) struct Prepared {
    pub root: PathBuf,
    pub warm: bool,
    pub stamp: String,
    _lease: crate::launch::files::LockedFile,
}

const BUNDLE: &str = "plugins/agentpack-bundle";

pub(in crate::pm::frozen) fn prepare(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    companions: &[u8],
    render_mcp: impl FnOnce(&Path, &serde_json::Value) -> Result<(), String>,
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
        |_, _| Ok(true),
        |bundle, _, pm, manifest| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::ClaudeLaunch(bundle, companions),
                pm,
            )?;
            if let Some(mcp) = direct_mcp(manifest, workspace, mode)?.as_ref() {
                render_mcp(bundle, mcp)?;
            }
            Ok((bundle.to_owned(), ()))
        },
        |()| Ok(()),
    )
}

pub(in crate::pm::frozen) fn prepare_omp(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[PathBuf],
    render: impl FnOnce(&Path, Option<&serde_json::Value>) -> Result<(), String>,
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
        |root, _, pm, manifest| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "omp"),
                pm,
            )?;
            render(root, direct_mcp(manifest, workspace, mode)?.as_ref())?;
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
    render: impl FnOnce(&Path, &Path, Option<&serde_json::Value>) -> Result<T, String>,
    finish: impl FnOnce(T) -> Result<(), String>,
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
        |root, state, pm, manifest| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "agy"),
                pm,
            )?;
            Ok((root.to_owned(), render(root, state, direct_mcp(manifest, workspace, mode)?.as_ref())?))
        },
        finish,
    )
}

fn direct_mcp(manifest: Option<&super::Manifest>, workspace: &Path, mode: &str) -> Result<Option<serde_json::Value>, Error> {
    let selected = super::Selection::new(manifest.and_then(|manifest| manifest.modes.get(mode))).map_err(rejected)?;
    let project = manifest.and_then(|manifest| manifest.mcp.as_ref());
    let mut mcp = project.cloned().unwrap_or_else(|| serde_json::json!({}));
    if selected.authored("mcp.json") {
        if let Some(authored) = super::authored::mcp(workspace)? {
            let mut entries = std::collections::BTreeMap::new();
            crate::cli::definition::mcp::authored_entries(&mut entries, &authored);
            if !entries.is_empty() && !mcp["servers"].is_object() {
                mcp["servers"] = serde_json::json!({});
            }
            for (name, entry) in entries {
                mcp["servers"][name] = entry.server;
            }
        }
    }
    if let Some(servers) = mcp["servers"].as_object_mut() {
        servers.retain(|_, server| {
            server["command"].as_str().is_some() && server["url"].is_null()
                && server["oauth"].is_null() && server["credential"].as_str().is_none_or(str::is_empty)
        });
    }
    Ok(selected.filter_mcp(mcp))
}

pub(in crate::pm::frozen) fn prepare_codex<T>(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    render: impl FnOnce(
        &Path,
        &Path,
        &mut crate::libraries::Handle,
        Option<&serde_json::Value>,
    ) -> Result<(PathBuf, T), String>,
    finish: impl FnOnce(T) -> Result<(), String>,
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
        |root, state, pm, manifest| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "codex"),
                pm,
            )?;
            Ok(render(root, state, pm, direct_mcp(manifest, workspace, mode)?.as_ref())?)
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
    render: impl FnOnce(&Path, &Path, Option<&serde_json::Value>) -> Result<T, String>,
    finish: impl FnOnce(T) -> Result<(), String>,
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
        |root, state, pm, manifest| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "grok"),
                pm,
            )?;
            Ok((root.to_owned(), render(root, state, direct_mcp(manifest, workspace, mode)?.as_ref())?))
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
    render: impl FnOnce(&Path, &mut crate::libraries::Handle, Option<&serde_json::Value>) -> Result<(), String>,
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
        |root, _, pm, manifest| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "cursor"),
                pm,
            )?;
            render(root, pm, direct_mcp(manifest, workspace, mode)?.as_ref())?;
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
    render: impl FnOnce(&Path, Option<&serde_json::Value>) -> Result<(), String>,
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
        |root, _, pm, manifest| {
            super::sync_with_pm(
                project,
                workspace,
                mode,
                super::super::Output::LaunchOverlay(root, "opencode"),
                pm,
            )?;
            render(root, direct_mcp(manifest, workspace, mode)?.as_ref())?;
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
    stage: impl FnOnce(
        &Path,
        &Path,
        &mut crate::libraries::Handle,
        Option<&super::Manifest>,
    ) -> Result<(PathBuf, T), Error>,
    finish: impl FnOnce(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    let component = crate::cli::definition::mode_component(mode);
    let builder = Builder::open_launch(project, &component)?;
    let target_component = crate::cli::definition::mode_component(target);
    let record = &format!("launch-sync-{component}.{target_component}.state");
    let cursor = builder.state.join("cursor-overlay.manifest");
    let active_cursor = match cursor.symlink_metadata() {
        Ok(info) if !info.is_file() => return Err(rejected("invalid Cursor overlay manifest")),
        Ok(info) => info.len() != 0,
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(io_error(&cursor, error));
        }
        _ => false,
    };
    let executable = std::env::current_exe().map_err(|error| rejected(error.to_string()))?;
    let mut raw_lock = document(&project.join("pack.lock"))?;
    let raw_manifest = document(&project.join("agentpack.toml"))?;
    super::check_dot_agents(workspace)?;
    let cache = builder.home.join("cache");
    let executable = launch_state::executable_stamp(&executable)?;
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
        let stamp = launch_state::digest(&staged, stamp, &executable);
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
        let packages = launch_state::lock_metadata(raw_lock.as_deref()).ok();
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
                let stamp = launch_state::digest(&staged, &stamp, &executable);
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
                        for entry in &packages.packages {
                            super::verify(
                                &mut pm,
                                &cache.join(&entry.cache_key),
                                &entry.content_hash,
                            )?;
                        }
                    }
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
    let mut pm = super::staging_pm()?;
    let mut lock = super::read_lock(&mut pm, raw_lock.as_deref())?;
    check_pins(&mut pm, &lock.packages)?;
    let manifest = raw_manifest
        .as_deref()
        .map(|bytes| decode_manifest(&mut pm, bytes, project))
        .transpose()?;
    let supports_mcp = true;
    super::staging_profile(workspace, manifest.as_ref(), &lock, mode, supports_mcp, false)?;
    if manifest
        .as_ref()
        .is_some_and(|definition| !definition.dependencies.is_empty())
    {
        crate::cli::definition::resolve_staging_dependencies(
            &mut pm,
            &builder.home,
            project,
            raw_manifest.as_deref().unwrap(),
            false,
            false,
        )?;
        raw_lock = document(&project.join("pack.lock"))?;
        lock = super::read_lock(&mut pm, raw_lock.as_deref())?;
        check_pins(&mut pm, &lock.packages)?;
        super::staging_profile(workspace, manifest.as_ref(), &lock, mode, supports_mcp, false)?;
    }
    let stamp = launch_state::cache_stamp(&cache, &lock.packages)?;
    let authored = super::authored::Authored::read(&mut pm, workspace)?;
    let reservation = builder.reserve()?;
    let result = (|| {
        let root = &reservation.root;
        let bundle = root.join(bundle);
        let parent = bundle.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        let connected = bundle.join(super::mcp_stage::PENDING);
        let (bundle, staged) = stage(&bundle, &builder.state, &mut pm, manifest.as_ref())?;
        let code_servers = root.join(BUNDLE).join(super::mcp_stage::FILE);
        if connected.is_file() {
            fs::create_dir_all(code_servers.parent().unwrap()).map_err(|e| io_error(&code_servers, e))?;
            fs::rename(&connected, &code_servers).map_err(|e| io_error(&code_servers, e))?;
        }
        let selected = super::Selection::new(manifest.as_ref().and_then(|manifest| manifest.modes.get(mode))).map_err(rejected)?;
        authored.write(workspace, target, &bundle, false, &selected)?;
        write_inventory(&mut pm, &project.join(".agents"), root, [(target, bundle.as_path())])?;
        authored.validate(&mut pm, workspace)?;
        if document(&project.join("pack.lock"))? != raw_lock
            || document(&project.join("agentpack.toml"))? != raw_manifest
            || launch_state::cache_stamp(&cache, &lock.packages)? != stamp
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
        if target == "codex" {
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
    builder.reclaim_alongside_launch(target);
    Ok(Prepared {
        root,
        warm: false,
        stamp,
        _lease: lease,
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
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o644)
        .open(&path)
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

fn enabled(name: &str) -> bool {
    matches!(
        std::env::var(name)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    )
}

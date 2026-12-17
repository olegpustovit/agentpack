use super::{
    check_pins, decode_manifest, document, generation::Builder, io_error, launch_state, libraries,
    provenance, publication, rejected, unsupported, Error,
};
use ap_abi::{ERR_OK, OP_PM_STAGED_MANIFEST};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

pub(crate) struct Prepared {
    pub root: PathBuf,
    pub warm: bool,
    _lease: File,
}

const BUNDLE: &str = "plugins/agentpack-bundle";

pub(in crate::pm::frozen) fn prepare(project: &Path, companions: &[u8]) -> Result<Prepared, Error> {
    prepare_target(
        project,
        "claude",
        BUNDLE,
        launch_state::RECORD,
        &[],
        &[".claude-plugin/plugin.json", "agentpack-settings.json"],
        |_, _| Ok(true),
        |bundle, _| {
            super::sync(
                project,
                super::super::Output::ClaudeLaunch(bundle, companions),
            )?;
            Ok((bundle.to_owned(), ()))
        },
        |()| Ok(()),
    )
}

pub(in crate::pm::frozen) fn prepare_omp(
    project: &Path,
    inherited: &[PathBuf],
    render: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        "omp",
        "omp",
        "launch-sync-default.omp-e1b771ff.state",
        inherited,
        &[".claude-plugin/plugin.json", ".omp-plugin/plugin.json"],
        |_, _| Ok(true),
        |root, _| {
            super::sync(project, super::super::Output::LaunchOverlay(root))?;
            render(root)?;
            Ok((root.to_owned(), ()))
        },
        |()| Ok(()),
    )
}

pub(in crate::pm::frozen) fn prepare_agy<T>(
    project: &Path,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    render: impl FnOnce(&Path, &Path) -> Result<T, String>,
    finish: impl FnOnce(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        "agy",
        "agy/agentpack-bundle",
        "launch-sync-default.agy-61eb2214.state",
        inherited,
        &["plugin.json"],
        verify,
        |root, state| {
            super::sync(project, super::super::Output::LaunchOverlay(root))?;
            Ok((root.to_owned(), render(root, state)?))
        },
        finish,
    )
}

pub(in crate::pm::frozen) fn prepare_codex<T>(
    project: &Path,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    render: impl FnOnce(&Path, &Path) -> Result<(PathBuf, T), String>,
    finish: impl FnOnce(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        "codex",
        "codex-home",
        "launch-sync-default.codex-57de4cf4.state",
        inherited,
        &[],
        verify,
        |root, state| {
            super::sync(project, super::super::Output::LaunchOverlay(root))?;
            Ok(render(root, state)?)
        },
        finish,
    )
}

pub(in crate::pm::frozen) fn prepare_grok<T>(
    project: &Path,
    inherited: &[PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    render: impl FnOnce(&Path, &Path) -> Result<T, String>,
    finish: impl FnOnce(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    prepare_target(
        project,
        "grok",
        "grok/agentpack-bundle",
        "launch-sync-default.grok-add92b9c.state",
        inherited,
        &["plugin.json"],
        verify,
        |root, state| {
            super::sync(project, super::super::Output::LaunchOverlay(root))?;
            Ok((root.to_owned(), render(root, state)?))
        },
        finish,
    )
}

fn prepare_target<T>(
    project: &Path,
    target: &str,
    bundle: &str,
    record: &str,
    inherited: &[PathBuf],
    required: &[&str],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    stage: impl FnOnce(&Path, &Path) -> Result<(PathBuf, T), Error>,
    finish: impl FnOnce(T) -> Result<(), String>,
) -> Result<Prepared, Error> {
    let builder = Builder::open_launch(project)?;
    let cursor = builder.state.join("cursor-overlay.manifest");
    match cursor.symlink_metadata() {
        Ok(info) if !info.is_file() => return Err(rejected("invalid Cursor overlay manifest")),
        Ok(info) if info.len() != 0 => return Err(unsupported("active Cursor workspace overlay")),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(io_error(&cursor, error))
        }
        _ => {}
    }
    let executable = std::env::current_exe().map_err(|error| rejected(error.to_string()))?;
    let raw_lock = document(&project.join("pack.lock"))?;
    let raw_manifest = document(&project.join("agentpack.toml"))?;
    let mut pm = libraries::load_pinned("pm")?.allocate()?;
    let lock = super::read_lock(&mut pm, raw_lock.as_deref())?;
    check_pins(&mut pm, &lock.packages)?;
    let manifest = raw_manifest
        .as_deref()
        .map(|bytes| decode_manifest(&mut pm, bytes, project))
        .transpose()?;
    super::require_frozen_launch(manifest.as_ref())?;
    super::staging_profile(project, manifest.as_ref(), &lock)?;
    let cache = builder.home.join("cache");
    let stamp = launch_state::cache_stamp(&cache, &lock.packages)?;
    let executable = launch_state::executable_stamp(&executable)?;
    let records_for = |root: &Path| {
        let (staged, digest) = provenance::fingerprints_for(
            &builder.home,
            &builder.state,
            project,
            project,
            root,
            "default",
            target,
            inherited,
        )
        .map_err(rejected)?;
        let launch = launch_state::encode(&staged, &stamp, &executable, root)?;
        let materialized = serde_json::to_string(&provenance::Materialized { digest })
            .map_err(|error| rejected(error.to_string()))?;
        Ok::<_, Error>((materialized, launch))
    };
    let saved = publication::private_record(&builder.state.join(record), builder.owner)?;
    if let Some((saved, root)) = saved.as_deref().and_then(|saved| {
        publication::recorded_root(saved, &builder.modes).map(|root| (saved, root))
    }) {
        if let Some(lease) = builder.lease(&root)? {
            let expected = records_for(&root)?;
            if saved == expected.1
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
                && (target != "agy"
                    || (super::exists(&builder.modes.join("default.current"))?
                        && super::generation::read_pointer(&builder.modes, builder.owner)?
                            == root.file_name().unwrap().to_string_lossy()))
                && verify(&root.join(bundle), &builder.state)?
            {
                if enabled("AGENTPACK_FULL_VERIFY") {
                    for entry in &lock.packages {
                        super::verify(&mut pm, &cache.join(&entry.cache_key), &entry.content_hash)?;
                    }
                }
                return Ok(Prepared {
                    root,
                    warm: true,
                    _lease: lease,
                });
            }
        }
    }
    let reservation = builder.reserve()?;
    let result = (|| {
        let root = &reservation.root;
        let bundle = root.join(bundle);
        let parent = bundle.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        let (bundle, staged) = stage(&bundle, &builder.state)?;
        let mut roots = target.as_bytes().to_vec();
        roots.push(0);
        roots.extend(bundle.as_os_str().as_encoded_bytes());
        roots.push(0);
        let agents = project.join(".agents");
        let (status, [data]) = pm.invoke(
            OP_PM_STAGED_MANIFEST,
            &[agents.as_os_str().as_encoded_bytes(), &roots],
            super::MAX_WIRE,
        )?;
        if status != ERR_OK {
            return Err(rejected(format!("stage inventory: PM status {status}")));
        }
        let path = root.join(".staged.json");
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o644)
            .open(&path)
            .and_then(|mut file| file.write_all(&data))
            .map_err(|error| io_error(&path, error))?;
        if document(&project.join("pack.lock"))? != raw_lock
            || document(&project.join("agentpack.toml"))? != raw_manifest
            || launch_state::cache_stamp(&cache, &lock.packages)? != stamp
        {
            return Err(rejected(
                "project definition or cache changed during staging",
            ));
        }
        let (materialized, launch) = records_for(root)?;
        if target == "codex" {
            finish(staged)?;
            return publication::publish_target(
                &builder,
                root,
                target,
                record,
                &materialized,
                &launch,
            );
        }
        if target == "claude" {
            publication::publish_launch(&builder, root, materialized, launch)?;
        } else {
            publication::publish_target(&builder, root, target, record, &materialized, &launch)?;
        }
        Ok(finish(staged)?)
    })();
    if let Err(error) = result {
        if !publication::referenced(&builder, &reservation.root, record) {
            reservation.discard()?;
        }
        return Err(error);
    }
    let (root, lease) = reservation.into_lease();
    builder.reclaim_alongside_launch(target);
    Ok(Prepared {
        root,
        warm: false,
        _lease: lease,
    })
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

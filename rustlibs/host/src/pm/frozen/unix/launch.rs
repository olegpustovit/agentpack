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
        let (staged, digest) = provenance::fingerprints(
            &builder.home,
            &builder.state,
            project,
            project,
            root,
            "default",
        )
        .map_err(rejected)?;
        let launch = launch_state::encode(&staged, &stamp, &executable, root)?;
        let materialized = serde_json::to_string(&provenance::Materialized { digest })
            .map_err(|error| rejected(error.to_string()))?;
        Ok::<_, Error>((materialized, launch))
    };
    let saved =
        publication::private_record(&builder.state.join(launch_state::RECORD), builder.owner)?;
    if let Some((saved, root)) = saved.as_deref().and_then(|saved| {
        publication::recorded_root(saved, &builder.modes).map(|root| (saved, root))
    }) {
        if let Some(lease) = builder.lease(&root)? {
            let expected = records_for(&root)?;
            if saved == expected.1 && launch_files(&root) {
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
        let plugins = root.join("plugins");
        fs::create_dir(&plugins).map_err(|error| io_error(&plugins, error))?;
        let bundle = root.join(BUNDLE);
        super::sync(
            project,
            super::super::Output::ClaudeLaunch(&bundle, companions),
        )?;
        let mut roots = b"claude\0".to_vec();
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
        publication::publish_launch(&builder, root, materialized, launch)
    })();
    if let Err(error) = result {
        if !publication::referenced(&builder, &reservation.root) {
            reservation.discard()?;
        }
        return Err(error);
    }
    let (root, lease) = reservation.into_lease();
    builder.reclaim_alongside_launch();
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

fn launch_files(root: &Path) -> bool {
    [
        root.join(".staged.json"),
        root.join(BUNDLE).join(".claude-plugin/plugin.json"),
        root.join(BUNDLE).join("agentpack-settings.json"),
    ]
    .iter()
    .all(|file| file.symlink_metadata().is_ok_and(|info| info.is_file()))
}

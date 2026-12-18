use super::*;
use std::{
    fs,
    io::{self, Write},
};

pub(crate) fn pin(pm: &mut Handle, home: &Path, spec: &str, live: bool) -> Result<Value, String> {
    let (module, commit) = spec.split_once('@').unwrap_or((spec, ""));
    let id = module
        .strip_prefix("library/")
        .filter(|id| id_valid(id))
        .ok_or("invalid Library package spec")?;
    if !commit.is_empty() && !valid_digest(commit) {
        return Err("invalid Library package commit".into());
    }
    let lib = libraries::load_pinned("db")?;
    let mut db = crate::state::bootstrap::open(home, &lib)?;
    let (offer, revision) = resolve(&mut db, id, commit, live).map_err(|error| error.1)?;
    materialize(pm, &mut db, home, &offer)?;
    let pin = scalar(
        &mut db,
        b"SELECT body FROM registry_objects WHERE digest=?",
        &[&text_param(&revision.package_ids[0])],
    )
    .map_err(|error| error.1)?
    .ok_or("Library package pin unavailable")?;
    Ok(serde_json::from_str(&pin).map_err(|_| "invalid Library package pin")?)
}

fn resolve(
    db: &mut Handle,
    id: &str,
    commit: &str,
    live: bool,
) -> Result<(Offer, Revision), Failure> {
    const UNAVAILABLE: Failure = (
        503,
        "The Library revision is not available here. Retry after replication.",
    );
    if (live || commit.is_empty()) && delete::find_tombstone(db, &text_param(id))?.is_some() {
        return Err(REMOVED);
    }
    if commit.is_empty() {
        return heads(db)?
            .into_iter()
            .find(|(offer, _)| offer.id == id)
            .ok_or(UNAVAILABLE);
    }
    let sql = b"SELECT r.digest FROM registry_objects r JOIN registry_objects p ON p.digest=json_extract(r.body,'$.package_ids[0]') WHERE json_type(r.body,'$.saved_package')='object' AND json_extract(r.body,'$.agentpack_id')=?1 AND json_extract(p.body,'$.commit')=?2 ORDER BY r.digest LIMIT 1";
    let revision = scalar(db, sql, &[&text_param(id), &text_param(commit)])?.ok_or(UNAVAILABLE)?;
    offer(db, &revision, false)
}

fn validate_stub(file: &TreeFile, name: &str) -> Result<(), String> {
    #[derive(Deserialize)]
    #[serde(default, deny_unknown_fields)]
    #[derive(Default)]
    struct Stub {
        name: String,
        version: String,
        description: String,
        #[serde(rename = "displayName")]
        display_name: String,
    }
    let body: Stub =
        serde_json::from_slice(&file.data).map_err(|_| "invalid Library package manifest")?;
    let (version, display) = match file.path.as_str() {
        ".claude-plugin/plugin.json" => ("", ""),
        ".cursor-plugin/plugin.json" => ("1.0.0", name),
        _ => ("1.0.0", ""),
    };
    if body.name != name
        || body.version != version
        || body.display_name != display
        || !body.description.is_empty()
        || file.executable
    {
        return Err("invalid Library package manifest".into());
    }
    Ok(())
}

fn materialize(pm: &mut Handle, db: &mut Handle, home: &Path, offer: &Offer) -> Result<(), String> {
    let cache = home.join("cache");
    fs::create_dir_all(&cache).map_err(|_| "Library package cache is unavailable")?;
    let destination = cache.join(&offer.cache_key);
    let verify_cache = |pm: &mut Handle, path: &Path| -> Result<(), String> {
        if !path.symlink_metadata().is_ok_and(|info| info.is_dir()) {
            return Err("Library package cache entry is not a real directory".into());
        }
        let (status, []) = pm.invoke(
            ap_abi::OP_PM_CACHE_VERIFY,
            &[
                path.as_os_str().as_encoded_bytes(),
                offer.content_hash.as_bytes(),
            ],
            0,
        )?;
        if status != ap_abi::ERR_OK {
            return Err("Library package cache failed content verification".into());
        }
        Ok(())
    };
    match destination.symlink_metadata() {
        Ok(_) => return verify_cache(pm, &destination),
        Err(err) if err.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return Err("Library package cache is unavailable".into()),
    }
    let data = scalar(
        db,
        b"SELECT body FROM registry_objects WHERE digest=?",
        &[&text_param(&offer.commit)],
    )
    .map_err(|error| error.1)?
    .ok_or("Library package tree has not replicated")?;
    verify(&offer.commit, &data).map_err(|error| error.1)?;
    let tree: Tree = serde_json::from_str(&data).map_err(|_| "invalid Library package tree")?;
    if tree.object_type != "saved-package-tree"
        || tree.schema != 1
        || tree.content_hash != offer.content_hash
        || tree.files.len() > MAX_FILES
        || tree.files.iter().map(|file| file.data.len()).sum::<usize>() > MAX_BYTES
        || tree
            .files
            .windows(2)
            .any(|pair| pair[0].path >= pair[1].path)
        || tree::digest(&tree.files) != tree.content_hash
        || json_string(&tree).map_err(|error| error.1)? != data
    {
        return Err("Library package tree failed content verification".into());
    }
    let mut manifests = 0;
    for file in &tree.files {
        if [
            ".claude-plugin/plugin.json",
            ".codex-plugin/plugin.json",
            ".cursor-plugin/plugin.json",
        ]
        .contains(&file.path.as_str())
        {
            validate_stub(file, &offer.name)?;
            manifests += 1;
        }
    }
    if manifests != 3 || tree.files.len() <= manifests {
        return Err("invalid Library package manifests".into());
    }
    let staged = tempfile::Builder::new()
        .prefix(".agentpack-library-")
        .tempdir_in(&cache)
        .map_err(|_| "prepare Library package cache")?;
    for file in tree.files {
        if !tree::portable(&file.path)
            || !["skills/", "agents/", "commands/"]
                .iter()
                .any(|prefix| file.path.starts_with(prefix))
                && ![
                    ".claude-plugin/plugin.json",
                    ".codex-plugin/plugin.json",
                    ".cursor-plugin/plugin.json",
                ]
                .contains(&file.path.as_str())
        {
            return Err("invalid path in Library package tree".into());
        }
        let path = staged.path().join(&file.path);
        fs::create_dir_all(path.parent().ok_or("invalid package tree path")?)
            .map_err(|_| "create Library package directory")?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if file.executable { 0o755 } else { 0o644 });
        }
        options
            .open(&path)
            .and_then(|mut output| output.write_all(&file.data))
            .map_err(|_| "write Library package file")?;
    }
    verify_cache(pm, staged.path())?;
    #[cfg(unix)]
    let publish = rustix::fs::renameat_with(
        rustix::fs::CWD,
        staged.path(),
        rustix::fs::CWD,
        &destination,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(io::Error::from);
    #[cfg(windows)]
    let publish = fs::rename(staged.path(), &destination);
    if publish.is_err() {
        return verify_cache(pm, &destination);
    }
    Ok(())
}

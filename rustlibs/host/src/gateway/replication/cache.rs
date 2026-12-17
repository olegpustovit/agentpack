use super::*;
use std::{fs, io};

pub(super) fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn hash(s: &str) -> bool {
    s.strip_prefix("sha256-tree-v2:").is_some_and(digest)
}
fn verify(pm: &mut Handle, path: &Path, expected: &str) -> Result<bool, String> {
    let (status, []) = pm.invoke(
        ap_abi::OP_PM_CACHE_VERIFY,
        &[path.as_os_str().as_encoded_bytes(), expected.as_bytes()],
        0,
    )?;
    match status {
        ap_abi::ERR_OK => Ok(true),
        3 => Ok(false),
        _ => Err("verify package tree".into()),
    }
}
fn tree(
    pm: &mut Handle,
    root: &Path,
    path: &Path,
    mut archive: Option<&mut tar::Builder<Vec<u8>>>,
) -> io::Result<u64> {
    let mut size = 0;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let file = entry.path();
        let name = file.strip_prefix(root).map_err(io::Error::other)?;
        let meta = entry.metadata()?;
        if meta.is_dir() {
            size += tree(pm, root, &file, archive.as_deref_mut())?;
            continue;
        }
        if meta.is_symlink() {
            let target = fs::read_link(&file)?;
            let (status, []) = pm
                .invoke(
                    ap_abi::OP_PM_ARCHIVE_LINK,
                    &[
                        name.as_os_str().as_encoded_bytes(),
                        target.as_os_str().as_encoded_bytes(),
                    ],
                    0,
                )
                .map_err(io::Error::other)?;
            if status != ap_abi::ERR_OK {
                return Err(io::Error::other("unsafe package link"));
            }
        } else if !meta.is_file() {
            return Err(io::Error::other("invalid package entry"));
        }
        size += meta.len();
        if let Some(writer) = archive.as_deref_mut() {
            if writer.get_ref().len() as u64 + meta.len() > 512 << 20 {
                return Err(io::Error::other("cache archive too large"));
            }
            writer.append_path_with_name(&file, name)?;
        }
    }
    Ok(size)
}
pub(super) fn advertise(db: &mut Handle, home: &Path) -> Result<(), String> {
    let mut entries = HashMap::new();
    let mut pm = None;
    match fs::read_dir(home.join("verified")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.to_string()),
        Ok(stamps) => {
            for entry in stamps {
                let entry = entry.map_err(|e| e.to_string())?;
                let name = entry.file_name();
                let Some(key) = name
                    .to_str()
                    .and_then(|s| s.strip_suffix(".json"))
                    .filter(|s| digest(s))
                else {
                    continue;
                };
                let meta = entry.metadata().map_err(|e| e.to_string())?;
                if !meta.is_file() || meta.len() > 65536 {
                    continue;
                }
                let stamp: Value =
                    serde_json::from_slice(&fs::read(entry.path()).map_err(|e| e.to_string())?)
                        .unwrap_or_default();
                let Some(expected) = stamp["content_hash"].as_str().filter(|s| hash(s)) else {
                    continue;
                };
                let root = home.join("cache").join(key);
                if !stamp["metadata"].as_str().is_some_and(|s| !s.is_empty())
                    || !root.symlink_metadata().is_ok_and(|m| m.is_dir())
                {
                    continue;
                }
                if pm.is_none() {
                    pm = Some(libraries::load_pinned("pm")?.allocate()?)
                }
                let handle = pm.as_mut().unwrap();
                if !verify(handle, &root, expected)? {
                    continue;
                }
                let size = tree(handle, &root, &root, None).map_err(|e| e.to_string())?;
                let verified = meta
                    .modified()
                    .map_err(|e| e.to_string())?
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                entries.insert(
                    key.to_owned(),
                    (expected.to_owned(), size as i64, verified as i64),
                );
            }
        }
    }
    let mut keys = strings(
        db,
        "SELECT cache_key FROM cache_locations WHERE node_id=(SELECT node_id FROM local_node)",
        &[],
        1,
    )?
    .into_iter()
    .map(|mut row| row.remove(0))
    .collect::<HashSet<_>>();
    keys.extend(entries.keys().cloned());
    for batch in keys.into_iter().collect::<Vec<_>>().chunks(64) {
        atomic(db, |db| {
            for key in batch {
                let param = text_param(key);
                if let Some((hash, size, verified)) = entries.get(key) {
                    execute(db,DB_EXEC,&[b"INSERT INTO cache_locations(cache_key,node_id,content_hash,size,verified_at) VALUES (?,(SELECT node_id FROM local_node),?,?,?) ON CONFLICT(cache_key,node_id) DO UPDATE SET content_hash=excluded.content_hash,size=excluded.size,verified_at=excluded.verified_at WHERE content_hash<>excluded.content_hash OR size<>excluded.size OR verified_at<>excluded.verified_at",&param,&text_param(hash),&integer(*size),&integer(*verified)])?;
                } else {
                    execute(db,DB_EXEC,&[b"DELETE FROM cache_locations WHERE cache_key=? AND node_id=(SELECT node_id FROM local_node)",&param])?;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}
pub(in crate::gateway) fn serve(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let key = call.param("cache_key")?;
    if !digest(&key) {
        return Err((400, "invalid cache key"));
    }
    if call.peer.is_some() {
        peer(g.db, call)?;
    } else if call.caller != Caller::Cli {
        return Err((403, "cache transfer requires local or peer transport"));
    }
    let expected = call.arg("hash").unwrap_or_default();
    if !expected.is_empty() && !hash(expected) {
        return Err((400, "invalid content hash"));
    }
    let missing = (404, "cache entry unavailable");
    let mismatch = (409, "cache integrity mismatch");
    let local=strings(g.db,"SELECT content_hash FROM cache_locations WHERE cache_key=? AND node_id=(SELECT node_id FROM local_node)",&[&text_param(&key)],1).map_err(|_|UNAVAILABLE)?.pop().ok_or(missing)?.remove(0);
    if !hash(&local) || !expected.is_empty() && local != expected {
        return Err(missing);
    }
    let root = g.archive.home.join("cache").join(key);
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(missing);
    }
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    if !verify(&mut pm, &root, &local).map_err(|_| UNAVAILABLE)? {
        return Err(mismatch);
    }
    let mut tar = tar::Builder::new(Vec::new());
    tar.follow_symlinks(false);
    tree(&mut pm, &root, &root, Some(&mut tar)).map_err(|_| UNAVAILABLE)?;
    if !verify(&mut pm, &root, &local).map_err(|_| UNAVAILABLE)? {
        return Err(mismatch);
    }
    Ok(add(
        Response::from_data(tar.into_inner().map_err(|_| UNAVAILABLE)?),
        "Content-Type",
        "application/x-tar",
    ))
}

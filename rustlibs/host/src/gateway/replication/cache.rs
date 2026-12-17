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
                    execute(
                        db,
                        DB_EXEC,
                        &[
                            b"INSERT INTO cache_locations(cache_key,node_id,content_hash,size,verified_at)
                                VALUES (?,(SELECT node_id FROM local_node),?,?,?)
                                ON CONFLICT(cache_key,node_id) DO UPDATE SET content_hash=excluded.content_hash,size=excluded.size,verified_at=excluded.verified_at
                                WHERE content_hash<>excluded.content_hash OR size<>excluded.size OR verified_at<>excluded.verified_at",
                            &param,
                            &text_param(hash),
                            &integer(*size),
                            &integer(*verified),
                        ],
                    )?;
                } else {
                    execute(
                        db,
                        DB_EXEC,
                        &[
                            b"DELETE FROM cache_locations WHERE cache_key=?
                        AND node_id=(SELECT node_id FROM local_node)",
                            &param,
                        ],
                    )?;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}
fn saved(db: &mut Handle, key: &str, hash: &str) -> Result<Option<tempfile::TempDir>, Failure> {
    let sql="SELECT p.digest,p.body,t.digest,t.body FROM registry_objects r, json_each(r.body,'$.package_ids') refs
 JOIN registry_objects p ON p.digest=refs.value JOIN registry_objects t ON t.digest=json_extract(p.body,'$.commit')
 WHERE json_type(r.body,'$.saved_package')='object' AND json_extract(r.body,'$.agentpack_id')=json_extract(p.body,'$.repo')
 AND json_extract(p.body,'$.module')='library/'||json_extract(p.body,'$.repo')
 AND json_extract(p.body,'$.cache_key')=? AND json_extract(p.body,'$.content_hash')=? LIMIT 1";
    let Some(row) = strings(db, sql, &[&text_param(key), &text_param(hash)], 4)
        .map_err(|_| UNAVAILABLE)?
        .pop()
    else {
        return Ok(None);
    };
    let invalid = (409, "cache integrity mismatch");
    for pair in row.chunks_exact(2) {
        if hex(&Sha256::digest(pair[1].as_bytes())) != pair[0] {
            return Err(invalid);
        }
    }
    let pkg: Value = serde_json::from_str(&row[1]).map_err(|_| invalid)?;
    let repo = pkg["repo"].as_str().ok_or(invalid)?;
    let url = format!("agentpack-library:{repo}@{}", row[2]);
    if repo.len() != 32
        || !repo.bytes().all(|b| b.is_ascii_hexdigit())
        || pkg["url"] != url
        || pkg["owner"] != "library"
        || pkg["kind"] != "plugin"
        || hex(&Sha256::digest(url.as_bytes())) != key
    {
        return Err(invalid);
    }
    #[derive(Deserialize)]
    struct File {
        path: String,
        data: String,
        #[cfg(unix)]
        #[serde(default)]
        executable: bool,
    }
    #[derive(Deserialize)]
    struct Tree {
        object_type: String,
        schema: i64,
        content_hash: String,
        files: Vec<File>,
    }
    let tree: Tree = serde_json::from_str(&row[3]).map_err(|_| invalid)?;
    if tree.schema != 1
        || tree.object_type != "saved-package-tree"
        || tree.content_hash != hash
        || tree.files.len() > 512
    {
        return Err(invalid);
    }
    let temp = tempfile::tempdir().map_err(|_| UNAVAILABLE)?;
    let mut remaining = 1usize << 20;
    let mut manifests = 0;
    let mut previous = String::new();
    for file in tree.files {
        let name = &file.path;
        if name <= &previous
            || name.contains([':', '\\'])
            || name
                .split('/')
                .any(|p| matches!(p, "" | "." | ".." | ".git"))
        {
            return Err(invalid);
        }
        let data = decode(&file.data).map_err(|_| invalid)?;
        remaining = remaining.checked_sub(data.len()).ok_or(invalid)?;
        if matches!(
            name.as_str(),
            ".claude-plugin/plugin.json"
                | ".codex-plugin/plugin.json"
                | ".cursor-plugin/plugin.json"
        ) {
            let manifest: Value = serde_json::from_slice(&data).map_err(|_| invalid)?;
            if !manifest["name"].is_string() || manifest["name"] != pkg["name"] {
                return Err(invalid);
            }
            manifests += 1;
        } else if !["skills/", "agents/", "commands/"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            return Err(invalid);
        }
        let path = temp.path().join(name);
        fs::create_dir_all(path.parent().ok_or(invalid)?).map_err(|_| UNAVAILABLE)?;
        let mut dst = fs::File::create_new(&path).map_err(|_| UNAVAILABLE)?;
        std::io::Write::write_all(&mut dst, &data).map_err(|_| UNAVAILABLE)?;
        #[cfg(unix)]
        if file.executable {
            use std::os::unix::fs::PermissionsExt;
            dst.set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(|_| UNAVAILABLE)?;
        }
        previous = file.path;
    }
    if manifests == 0 {
        return Err(invalid);
    }
    Ok(Some(temp))
}
fn relay(db: &mut Handle, key: &str, hash: &str) -> Result<Reply, Failure> {
    let peers = strings(
        db,
        "SELECT node_id FROM cache_locations WHERE cache_key=?
        AND content_hash=? AND node_id<>(SELECT node_id
        FROM local_node) ORDER BY node_id",
        &[&text_param(key), &text_param(hash)],
        1,
    )
    .map_err(|_| UNAVAILABLE)?;
    let resolve = mesh::resolve(db);
    let client = lifecycle::local_client(Duration::from_secs(30));
    for peer in peers {
        if !mesh::enrolled(db, &peer[0])? {
            continue;
        }
        let Some(addr) = resolve(&peer[0]) else {
            continue;
        };
        let Ok(mut response) = client
            .get(format!("http://{addr}/api/cache/{key}?hash={hash}"))
            .call()
        else {
            continue;
        };
        if response.status().as_u16() == 200 {
            let data = response
                .body_mut()
                .with_config()
                .limit(512 << 20)
                .read_to_vec()
                .map_err(|_| UNAVAILABLE)?;
            return Ok(add(
                Response::from_data(data),
                "Content-Type",
                "application/x-tar",
            ));
        }
    }
    Err((404, "cache entry unavailable"))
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
    let stored = strings(
        g.db,
        "SELECT content_hash FROM cache_locations WHERE cache_key=?
        AND node_id=(SELECT node_id FROM local_node)",
        &[&text_param(&key)],
        1,
    )
    .map_err(|_| UNAVAILABLE)?
    .pop()
    .map(|mut row| row.remove(0))
    .unwrap_or_default();
    let cached = g.archive.home.join("cache").join(&key);
    let saved_tree;
    let (root, local) = if hash(&stored)
        && (expected.is_empty() || stored == expected)
        && cached.symlink_metadata().is_ok_and(|m| m.is_dir())
    {
        (cached.as_path(), stored.as_str())
    } else {
        if expected.is_empty() {
            return Err(missing);
        }
        saved_tree = saved(g.db, &key, expected)?;
        match &saved_tree {
            Some(dir) => (dir.path(), expected),
            None if call.caller == Caller::Cli => return relay(g.db, &key, expected),
            None => return Err(missing),
        }
    };
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    if !verify(&mut pm, root, local).map_err(|_| UNAVAILABLE)? {
        return Err(mismatch);
    }
    let mut tar = tar::Builder::new(Vec::new());
    tar.follow_symlinks(false);
    tree(&mut pm, root, root, Some(&mut tar)).map_err(|_| UNAVAILABLE)?;
    if !verify(&mut pm, root, local).map_err(|_| UNAVAILABLE)? {
        return Err(mismatch);
    }
    Ok(add(
        Response::from_data(tar.into_inner().map_err(|_| UNAVAILABLE)?),
        "Content-Type",
        "application/x-tar",
    ))
}

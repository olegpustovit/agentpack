//! Read and materialize saved Library packages from the local replicated state.

use super::{hex, lock::Package, open_database, Handle};
use crate::state::{db_string, execute, scan_bound_rows, text_param, DB_EXEC, DB_PREPARE};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::LazyLock,
};

const INVALID: &str = "Review the package name, selection, and operation ID.";
const UNAVAILABLE: &str = "The Library revision is not available here. Retry after replication.";
const MAX_BYTES: usize = 1 << 20;
const MAX_FILES: usize = 512;
const MANIFESTS: [&str; 3] = [
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    ".codex-plugin/plugin.json",
];

pub(super) fn pin(pm: &mut Handle, home: &Path, spec: &str, live: bool) -> Result<Package, String> {
    let (module, commit) = spec.split_once('@').unwrap_or((spec, ""));
    let id = module
        .strip_prefix("library/")
        .filter(|id| id_valid(id))
        .ok_or(INVALID)?;
    if !commit.is_empty() && !valid_digest(commit) {
        return Err(INVALID.into());
    }

    let path = std::path::absolute(home.join("state.db")).map_err(|error| error.to_string())?;
    if !path.symlink_metadata().is_ok_and(|info| info.is_file()) {
        return Err(UNAVAILABLE.into());
    }
    #[cfg(windows)]
    if path.to_str().is_none() {
        return Err("state database requires a Unicode Windows path".into());
    }
    let mut db = open_database(&path, false)?;
    execute(&mut db, DB_EXEC, &[b"BEGIN"])?;
    if (live || commit.is_empty()) && removed(&mut db, id)? {
        return Err("The Library package was removed.".into());
    }

    let revision_id = if commit.is_empty() {
        let sql = b"SELECT r.digest FROM registry_objects r
            WHERE json_type(r.body,'$.saved_package')='object' AND json_extract(r.body,'$.agentpack_id')=?1
            AND NOT EXISTS(SELECT 1 FROM registry_objects s, json_each(s.body,'$.parent_ids') p
                WHERE json_type(s.body,'$.saved_package')='object' AND p.value=r.digest)
            ORDER BY r.digest LIMIT 2";
        let mut heads = Vec::new();
        rows(&mut db, sql, &[&text_param(id)], 1, |row| {
            heads.push(db_string(row)?);
            Ok(())
        })?;
        let [head] = heads.as_slice() else {
            return Err(UNAVAILABLE.into());
        };
        head.clone()
    } else {
        let sql = b"SELECT r.digest FROM registry_objects r
            JOIN registry_objects p ON p.digest=json_extract(r.body,'$.package_ids[0]')
            WHERE json_type(r.body,'$.saved_package')='object' AND json_extract(r.body,'$.agentpack_id')=?1
            AND json_extract(p.body,'$.commit')=?2 ORDER BY r.digest LIMIT 1";
        scalar(&mut db, sql, &[&text_param(id), &text_param(commit)])?.ok_or(UNAVAILABLE)?
    };
    let data = object(&mut db, &revision_id)?.ok_or("library item not found")?;
    let revision: Revision = serde_json::from_str(&data).map_err(|_| INVALID)?;
    if revision.schema != 1
        || revision.agentpack_id != id
        || revision.package_ids.len() != 1
        || json_string(&revision)? != data
    {
        return Err(INVALID.into());
    }

    let data = object(&mut db, &revision.package_ids[0])?.ok_or("library item not found")?;
    let record = PackageRecord::decode(&data)?;
    let url = format!("agentpack-library:{id}@{}", record.commit);
    if record.module != module
        || record.url != url
        || record.cache_key != hex(&Sha256::digest(url.as_bytes()))
        || !valid_digest(&record.commit)
        || !valid_name(&record.name)
    {
        return Err(INVALID.into());
    }
    let package = record.into();
    materialize(pm, &mut db, home, &package)?;
    Ok(package)
}

fn rows(
    db: &mut Handle,
    sql: &[u8],
    params: &[&[u8]],
    columns: u32,
    mut row: impl FnMut(&mut &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    // A package tree contains up to 1 MiB of file data before base64 and JSON encoding.
    scan_bound_rows(db, DB_PREPARE, sql, params, columns, 4 << 20, |cells| {
        row(cells)?;
        Ok(true)
    })
}

fn scalar(db: &mut Handle, sql: &[u8], params: &[&[u8]]) -> Result<Option<String>, String> {
    let mut result = None;
    rows(db, sql, params, 1, |row| {
        result = Some(db_string(row)?);
        Ok(())
    })?;
    Ok(result)
}

fn object(db: &mut Handle, id: &str) -> Result<Option<String>, String> {
    let body = scalar(
        db,
        b"SELECT body FROM registry_objects WHERE digest=?",
        &[&text_param(id)],
    )?;
    if let Some(body) = &body {
        verify(id, body)?;
    }
    Ok(body)
}

fn verify(id: &str, body: &str) -> Result<(), String> {
    if hex(&Sha256::digest(body.as_bytes())) != id {
        return Err("registry object digest mismatch".into());
    }
    Ok(())
}

fn id_valid(id: &str) -> bool {
    id.len() == 32 && lower_hex(id)
}

fn valid_digest(id: &str) -> bool {
    id.len() == 64 && lower_hex(id)
}

fn lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn valid_name(name: &str) -> bool {
    static NAME: LazyLock<regex_lite::Regex> =
        LazyLock::new(|| regex_lite::Regex::new(r"^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$").unwrap());
    name.len() <= 48 && NAME.is_match(name) && crate::state::obs::redact_text(name) == name
}

fn removed(db: &mut Handle, id: &str) -> Result<bool, String> {
    #[derive(Deserialize)]
    struct Tombstone {
        id: String,
        schema: u8,
        agentpack_id: String,
        revisions: Vec<String>,
        #[serde(rename = "created_at")]
        _created_at: DateTime<Utc>,
    }
    let sql = b"SELECT digest,body FROM registry_tombstones WHERE json_extract(body,'$.agentpack_id')=? ORDER BY digest LIMIT 1";
    let mut removed = false;
    rows(db, sql, &[&text_param(id)], 2, |row| {
        let digest = db_string(row)?;
        let body = db_string(row)?;
        verify(&digest, &body)?;
        let invalid = "invalid registry tombstone object";
        let record: Tombstone = serde_json::from_str(&body).map_err(|_| invalid)?;
        if record.schema != 1
            || !record.id.is_empty()
            || record.agentpack_id != id
            || !record.revisions.iter().all(|id| valid_digest(id))
        {
            return Err(invalid.into());
        }
        removed = true;
        Ok(())
    })?;
    Ok(removed)
}

#[derive(Deserialize, Serialize)]
struct Item {
    id: String,
    paths: Vec<String>,
    content_hash: String,
}

#[derive(Deserialize, Serialize)]
struct Source {
    checkout: String,
    items: Vec<Item>,
}

#[derive(Deserialize, Serialize)]
struct Revision {
    saved_package: Source,
    id: String,
    schema: u8,
    agentpack_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parent_ids: Vec<String>,
    manifest: String,
    lock: String,
    package_ids: Vec<String>,
    source_node: String,
    project: String,
    #[serde(serialize_with = "time")]
    created_at: DateTime<Utc>,
}

fn empty(value: &str) -> bool {
    value.is_empty()
}
fn zero(value: &u8) -> bool {
    *value == 0
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct PackageRecord {
    id: String,
    #[serde(skip_serializing_if = "zero")]
    schema: u8,
    module: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    direct: bool,
    commit: String,
    #[serde(alias = "contentHash", skip_serializing_if = "empty")]
    content_hash: String,
    kind: String,
    url: String,
    owner: String,
    repo: String,
    #[serde(skip_serializing_if = "empty")]
    path: String,
    #[serde(alias = "cacheKey")]
    cache_key: String,
    #[serde(skip_serializing_if = "empty")]
    name: String,
    #[serde(skip_serializing_if = "empty")]
    source_node: String,
    #[serde(skip_serializing_if = "empty")]
    project: String,
}

impl PackageRecord {
    fn decode(data: &str) -> Result<Self, String> {
        const INVALID: &str = "invalid registry package object";
        let package: Self = serde_json::from_str(data).map_err(|_| INVALID)?;
        if !matches!(package.schema, 0 | 1)
            || package.module.is_empty()
            || package.commit.is_empty()
            || !matches!(package.kind.as_str(), "skill" | "plugin")
            || !super::package::valid_cache_key(&package.cache_key)
            || (!package.content_hash.is_empty()
                && !["sha256-tree-v1:", "sha256-tree-v2:"].iter().any(|prefix| {
                    package
                        .content_hash
                        .strip_prefix(prefix)
                        .is_some_and(valid_digest)
                }))
        {
            return Err(INVALID.into());
        }
        if [
            &package.module,
            &package.commit,
            &package.url,
            &package.owner,
            &package.repo,
            &package.path,
            &package.cache_key,
            &package.name,
            &package.source_node,
            &package.project,
        ]
        .iter()
        .any(|value| {
            value.as_str() != "<local>" && crate::state::obs::redact_text(value) != value.as_str()
        }) {
            return Err("registry package contains credential-shaped metadata".into());
        }
        if !package.id.is_empty() || json_string(&package)? != data {
            return Err("registry package is not canonical".into());
        }
        Ok(package)
    }
}

impl From<PackageRecord> for Package {
    fn from(record: PackageRecord) -> Self {
        let PackageRecord {
            module,
            direct,
            kind,
            url,
            owner,
            repo,
            path,
            commit,
            cache_key,
            content_hash,
            name,
            ..
        } = record;
        Self {
            module,
            direct,
            kind,
            url,
            owner,
            repo,
            path,
            commit,
            cache_key,
            content_hash,
            name,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Tree {
    object_type: String,
    schema: u8,
    content_hash: String,
    files: Vec<TreeFile>,
}

#[derive(Deserialize, Serialize)]
struct TreeFile {
    path: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    executable: bool,
    #[serde(with = "base64_bytes")]
    data: Vec<u8>,
}

fn portable(name: &str) -> bool {
    if name.len() > 512 || name.split('/').count() > 32 {
        return false;
    }
    name.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && part.len() <= 255
            && !part.ends_with([' ', '.'])
            && !part.contains(['<', '>', ':', '"', '\\', '|', '?', '*'])
            && !part.chars().any(|c| c < ' ')
            && !part.eq_ignore_ascii_case(".git")
            && !reserved(
                part.split('.')
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches(' '),
            )
    })
}

fn reserved(base: &str) -> bool {
    let base = base.to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|tail| {
            matches!(
                tail,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn tree_digest(files: &[TreeFile]) -> String {
    let mut hash = Sha256::new();
    for file in files {
        let kind = if file.executable { 'x' } else { 'f' };
        hash.update(format!("{kind}\0{}\0{}\0", file.path, file.data.len()));
        hash.update(&file.data);
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256-tree-v2:{digest}")
}

mod base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        s.serialize_str(&encoded)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(text.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

fn time<S: serde::Serializer>(value: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    let mut stamp = value.format("%Y-%m-%dT%H:%M:%S%.f").to_string();
    if stamp.contains('.') {
        stamp.truncate(stamp.trim_end_matches('0').len());
    }
    stamp.push('Z');
    serializer.serialize_str(&stamp)
}

fn json_string(value: impl Serialize) -> Result<String, String> {
    Ok(serde_json::to_string(&value)
        .map_err(|error| error.to_string())?
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029"))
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

fn materialize(pm: &mut Handle, db: &mut Handle, home: &Path, pin: &Package) -> Result<(), String> {
    let cache = home.join("cache");
    fs::create_dir_all(&cache).map_err(|_| "Library package cache is unavailable")?;
    let destination = cache.join(&pin.cache_key);
    let verify_cache = |pm: &mut Handle, path: &Path| -> Result<(), String> {
        if !path.symlink_metadata().is_ok_and(|info| info.is_dir()) {
            return Err("Library package cache entry is not a real directory".into());
        }
        let (status, []) = pm.invoke(
            ap_abi::OP_PM_CACHE_VERIFY,
            &[
                path.as_os_str().as_encoded_bytes(),
                pin.content_hash.as_bytes(),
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
    let data = object(db, &pin.commit)?.ok_or("Library package tree has not replicated")?;
    let tree: Tree = serde_json::from_str(&data).map_err(|_| "invalid Library package tree")?;
    if tree.object_type != "saved-package-tree"
        || tree.schema != 1
        || tree.content_hash != pin.content_hash
        || tree.files.len() > MAX_FILES
        || tree.files.iter().map(|file| file.data.len()).sum::<usize>() > MAX_BYTES
        || tree
            .files
            .windows(2)
            .any(|pair| pair[0].path >= pair[1].path)
        || tree_digest(&tree.files) != tree.content_hash
        || json_string(&tree)? != data
    {
        return Err("Library package tree failed content verification".into());
    }
    let mut manifests = 0;
    for file in &tree.files {
        if MANIFESTS.contains(&file.path.as_str()) {
            validate_stub(file, &pin.name)?;
            manifests += 1;
        }
    }
    if manifests != MANIFESTS.len() || tree.files.len() <= manifests {
        return Err("invalid Library package manifests".into());
    }
    let staged = tempfile::Builder::new()
        .prefix(".agentpack-library-")
        .tempdir_in(&cache)
        .map_err(|_| "prepare Library package cache")?;
    for file in tree.files {
        if !portable(&file.path)
            || !["skills/", "agents/", "commands/"]
                .iter()
                .any(|prefix| file.path.starts_with(prefix))
                && !MANIFESTS.contains(&file.path.as_str())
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
        #[cfg(windows)]
        if file.executable {
            crate::platform::staging::set_executable(&path, true)
                .map_err(|_| "preserve Library package executable mode")?;
        }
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

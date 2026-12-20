use super::*;
use ap_abi::{ERR_OK, OP_PM_DECODE_PROJECT_LOCK};

fn empty(value: &str) -> bool {
    value.is_empty()
}
fn zero(value: &u8) -> bool {
    *value == 0
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct PackageRecord {
    pub(super) id: String,
    #[serde(skip_serializing_if = "zero")]
    schema: u8,
    pub(super) module: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    direct: bool,
    pub(super) commit: String,
    #[serde(alias = "contentHash", skip_serializing_if = "empty")]
    pub(super) content_hash: String,
    kind: String,
    pub(super) url: String,
    pub(super) owner: String,
    pub(super) repo: String,
    #[serde(skip_serializing_if = "empty")]
    path: String,
    #[serde(alias = "cacheKey")]
    pub(super) cache_key: String,
    #[serde(skip_serializing_if = "empty")]
    pub(super) name: String,
    #[serde(skip_serializing_if = "empty")]
    pub(super) source_node: String,
    #[serde(skip_serializing_if = "empty")]
    project: String,
}

impl PackageRecord {
    pub(super) fn decode(id: String, data: &str) -> Result<Self, Failure> {
        const INVALID: Failure = (400, "invalid registry package object");
        verify(&id, data)?;
        let mut package: Self = serde_json::from_str(data).map_err(|_| INVALID)?;
        if !matches!(package.schema, 0 | 1)
            || package.module.is_empty()
            || package.commit.is_empty()
            || !matches!(package.kind.as_str(), "skill" | "plugin")
            || !path_component(&package.cache_key)
            || (!package.content_hash.is_empty()
                && !["sha256-tree-v1:", "sha256-tree-v2:"].iter().any(|prefix| {
                    package
                        .content_hash
                        .strip_prefix(prefix)
                        .is_some_and(valid_digest)
                }))
        {
            return Err(INVALID);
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
            return Err((400, "registry package contains credential-shaped metadata"));
        }
        if !package.id.is_empty() || json_string(&package)? != data {
            return Err((400, "registry package is not canonical"));
        }
        package.id = id;
        Ok(package)
    }
}

pub(in crate::gateway) fn library_packages(
    g: &mut Gateway,
    request: Request,
    call: &Call,
) {
    call.background(g, request, |home, _| {
        let mut db = sessions::connection().map_err(|_| UNAVAILABLE)?;
        bootstrap::run(&mut db, home)?;
        super::super::json(list(&mut db)?)
    });
}

pub(super) fn list(db: &mut Handle) -> Result<Vec<PackageRecord>, Failure> {
    // Saved packages appear here only when an ordinary Library revision references their pins.
    let mut rows = Vec::new();
    let sql = b"SELECT digest,body FROM registry_objects WHERE json_type(body,'$.module') IS NOT NULL AND json_extract(body,'$.module') NOT GLOB 'library/*'
        UNION
        SELECT p.digest,p.body FROM registry_objects r,json_each(r.body,'$.package_ids') package
        LEFT JOIN registry_objects p ON p.digest=package.value
        WHERE json_type(r.body,'$.manifest') IS NOT NULL AND json_type(r.body,'$.saved_package') IS NULL
        AND NOT EXISTS(SELECT 1 FROM registry_tombstones t WHERE json_extract(t.body,'$.agentpack_id')=json_extract(r.body,'$.agentpack_id'))
        ORDER BY digest";
    bound_rows(db, DB_PREPARE, sql, &[], 2, |row| {
        rows.push((db_string(row)?, db_string(row)?));
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    let mut packages = rows
        .into_iter()
        .map(|(id, body)| PackageRecord::decode(id, &body))
        .collect::<Result<Vec<_>, _>>()?;
    packages.sort_by(|a, b| (&a.module, &a.commit).cmp(&(&b.module, &b.commit)));
    Ok(packages)
}

pub(in crate::gateway::projects) fn decode_lock(
    pm: &mut Handle,
    bytes: &[u8],
) -> Result<Vec<Value>, Failure> {
    const INVALID: Failure = (400, "invalid agentpack revision lock");
    #[derive(Deserialize)]
    struct Lock {
        #[serde(default)]
        packages: Vec<Value>,
    }
    let (status, [data]) = pm
        .invoke(OP_PM_DECODE_PROJECT_LOCK, &[bytes], 8 << 20)
        .map_err(|_| INVALID)?;
    if status != ERR_OK {
        return Err(INVALID);
    }
    Ok(serde_json::from_slice::<Lock>(&data)
        .map_err(|_| INVALID)?
        .packages)
}

pub(super) fn store_cached(db: &mut Handle, pin: Value) -> Result<(), Failure> {
    let mut pin: PackageRecord = serde_json::from_value(pin).map_err(|_| (400, "invalid package registry record"))?;
    pin.schema = 1;
    let body = json_string(&pin)?;
    PackageRecord::decode(digest(&body), &body)?;
    capture::store_object(db, body).map(|_| ())
}

pub(super) fn store_pin(
    db: &mut Handle,
    pin: Value,
    node: &str,
    project: &str,
) -> Result<String, Failure> {
    let mut pin: PackageRecord =
        serde_json::from_value(pin).map_err(|_| (400, "invalid package registry record"))?;
    pin.schema = 1;
    pin.source_node = node.into();
    pin.project = project.into();
    let body = json_string(&pin)?;
    PackageRecord::decode(digest(&body), &body)?;
    capture::store_object(db, body)
}

use super::*;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

mod bootstrap;
pub(super) mod capture;
mod catalog;
pub(in crate::gateway) use catalog::{catalog, latest, spawn_catalog_refresh, PackageCatalog};
mod delete;
mod details;
mod draft_review;
pub(in crate::gateway) use draft_review::{draft_state, review as review_draft};
pub(in crate::gateway) mod merge;
mod normalize;
pub(in crate::gateway) use merge::{conflict, resolve as resolve_conflict};
pub(super) mod packages;
mod preview;
mod rename;
pub(crate) mod saved;
pub(in crate::gateway) use saved::save as save_package;
mod restore;
pub(in crate::gateway) use capture::save_agentpack;
pub(in crate::gateway) use delete::delete_library_item;
pub(in crate::gateway) use details::{agentpack, agentpacks};
pub(in crate::gateway) use packages::library_packages;
pub(super) use preview::compare_checkout;
pub(in crate::gateway) use preview::restore_preview;
pub(super) use rename::agentpack as pack_record;
pub(in crate::gateway) use rename::rename_agentpack;
pub(in crate::gateway) use restore::restore;

const MISSING: Failure = (404, "library item not found");
const INVALID_DRAFT: Failure = (400, "invalid registry draft");

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Pin {
    commit: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    content_hash: String,
    cache_key: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct DraftInput {
    item: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    revision: String,
    node: String,
    directory: String,
    reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pack_id: String,
    folder_identity: String,
    expected_pins: Option<BTreeMap<String, Pin>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    needed_holder: String,
}

#[derive(Deserialize, Serialize)]
struct Draft {
    id: String,
    #[serde(flatten)]
    input: DraftInput,
    created_at: DateTime<Utc>,
}

fn valid_id(id: &str) -> bool {
    (16..=64).contains(&id.len()) && path_component(id)
}

fn path_component(value: &str) -> bool {
    !value.contains(['/', '\\', char::from(0)])
        && Path::new(value)
            .file_name()
            .is_some_and(|name| name == value)
}

fn valid_digest(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

impl DraftInput {
    fn complete(&self) -> bool {
        [
            &self.item,
            &self.node,
            &self.directory,
            &self.reason,
            &self.folder_identity,
        ]
        .iter()
        .all(|s| !s.trim().is_empty())
    }

    fn pins_valid(&self) -> bool {
        self.expected_pins
            .iter()
            .flat_map(|pins| pins.iter())
            .all(|(module, pin)| {
                !module.is_empty()
                    && !pin.commit.is_empty()
                    && path_component(&pin.cache_key)
                    && (pin.content_hash.is_empty()
                        || ["sha256-tree-v2:", "sha256-tree-v1:"].iter().any(|prefix| {
                            pin.content_hash
                                .strip_prefix(prefix)
                                .is_some_and(valid_digest)
                        }))
            })
    }
}

fn decode(id: &str, body: &str) -> Result<Draft, Failure> {
    let draft: Draft = serde_json::from_str(body).map_err(|_| INVALID_DRAFT)?;
    if draft.id != id || !draft.input.complete() {
        return Err(INVALID_DRAFT);
    }
    if !draft.input.pins_valid() {
        return Err((400, "invalid registry draft package pin"));
    }
    Ok(draft)
}

fn is_local(db: &mut Handle, node: &str) -> Result<bool, Failure> {
    Ok(integer_query(db, b"SELECT EXISTS(SELECT 1 FROM local_node WHERE node_id=?1 UNION ALL SELECT 1 FROM local_node_aliases WHERE node_id=?1)", &[&text_param(node)]).map_err(|_| UNAVAILABLE)? == Some(1))
}

fn list(db: &mut Handle) -> Result<Vec<Draft>, Failure> {
    let mut rows = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT id,body FROM registry_drafts",
        &[],
        2,
        |row| {
            rows.push((db_string(row)?, db_string(row)?));
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    let mut drafts = Vec::with_capacity(rows.len());
    for (id, body) in rows {
        if !valid_id(&id) {
            return Err((400, "invalid draft id"));
        }
        let mut draft = decode(&id, &body)?;
        if is_local(db, &draft.input.node)? {
            draft.input.node = "local".into();
        }
        drafts.push(draft);
    }
    drafts.sort_unstable_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
    Ok(drafts)
}

pub(in crate::gateway) fn drafts(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    match request.method() {
        Method::Get | Method::Head => super::json(list(g.db)?),
        Method::Post => {
            let mut input: DraftInput = read(request)?;
            if !input.complete() {
                return Err((
                    400,
                    "draft item, node, directory, reason and folder identity are required",
                ));
            }
            if !input.revision.is_empty() && !valid_digest(&input.revision)
                || !input.pack_id.is_empty() && !valid_id(&input.pack_id)
            {
                return Err((400, "invalid draft reference"));
            }
            if !input.pins_valid() {
                return Err((400, "invalid draft package pin"));
            }
            input.expected_pins.get_or_insert_with(BTreeMap::new);
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes).map_err(|_| UNAVAILABLE)?;
            let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let draft = Draft {
                id,
                input,
                created_at: std::time::SystemTime::now().into(),
            };
            let body = serde_json::to_string(&draft).map_err(|_| UNAVAILABLE)?;
            exec(g.db, &[b"INSERT INTO registry_drafts(id,body) VALUES (?,CASE WHEN ?='local' THEN json_set(?3,'$.node',(SELECT node_id FROM local_node WHERE id=1)) ELSE ?3 END)", &text_param(&draft.id), &text_param(&draft.input.node), &text_param(&body)])?;
            super::json(draft)
        }
        Method::Delete => {
            let id = call.param("id")?;
            if !valid_id(&id) {
                return Err((400, "invalid draft id"));
            }
            transaction(g.db, true, |db| {
                let param = text_param(&id);
                let body = scalar(
                    db,
                    b"SELECT body FROM registry_drafts WHERE id=?",
                    &[&param],
                )?
                .ok_or(MISSING)?;
                decode(&id, &body)?;
                exec(db, &[b"DELETE FROM registry_drafts WHERE id=?", &param])
            })?;
            super::json(json!({"discarded": true}))
        }
        _ => Err((405, "Method Not Allowed")),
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

fn digest(body: &str) -> String {
    Sha256::digest(body.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn verify(id: &str, body: &str) -> Result<(), Failure> {
    if digest(body) != id {
        return Err((400, "registry object digest mismatch"));
    }
    Ok(())
}

// Every Library read asked for one agentpack's revisions with a json_extract scan of the whole
// table, on the gateway thread: 532 packs made one listing ~780k scans and stalled every peer.
// Registry objects are content-addressed and only appended or removed, so a row count and the
// highest rowid identify the table's contents; regroup all revisions once when they change.
type Grouped = std::collections::HashMap<String, Vec<(String, String)>>;
static REVISIONS: std::sync::Mutex<Option<((i64, i64), std::sync::Arc<Grouped>)>> = std::sync::Mutex::new(None);

fn revisions(db: &mut Handle, pack: &[u8]) -> Result<Vec<(String, String)>, Failure> {
    let mut stamp = (0, 0);
    bound_rows(db, DB_PREPARE, b"SELECT count(*),coalesce(max(rowid),0) FROM registry_objects", &[], 2, |row| {
        stamp = (take_integer(row)?, take_integer(row)?);
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    let cached = REVISIONS.lock().unwrap().as_ref().filter(|(at, _)| *at == stamp).map(|(_, g)| g.clone());
    let grouped = match cached {
        Some(grouped) => grouped,
        None => {
            let mut grouped = Grouped::new();
            bound_rows(db, DB_PREPARE, b"SELECT json_extract(body,'$.agentpack_id'),digest,body FROM registry_objects WHERE json_type(body,'$.manifest') IS NOT NULL AND json_type(body,'$.agentpack_id')='text' ORDER BY digest", &[], 3, |row| {
                let pack = db_string(row)?;
                grouped.entry(pack).or_default().push((db_string(row)?, db_string(row)?));
                Ok(())
            }).map_err(|_| UNAVAILABLE)?;
            let grouped = std::sync::Arc::new(grouped);
            *REVISIONS.lock().unwrap() = Some((stamp, grouped.clone()));
            grouped
        }
    };
    // pack is a bound text parameter: a type tag byte, then the ID.
    let id = pack.strip_prefix(&[3]).and_then(|id| std::str::from_utf8(id).ok());
    Ok(id.and_then(|id| grouped.get(id)).cloned().unwrap_or_default())
}

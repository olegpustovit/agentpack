use super::*;

#[derive(Deserialize, Serialize)]
pub(super) struct Tombstone {
    id: String,
    schema: u8,
    agentpack_id: String,
    revisions: Vec<String>,
    #[serde(serialize_with = "time")]
    created_at: DateTime<Utc>,
}

pub(super) fn find_tombstone(db: &mut Handle, pack: &[u8]) -> Result<Option<Tombstone>, Failure> {
    let mut found = None;
    bound_rows(db, DB_PREPARE, b"SELECT digest,body FROM registry_tombstones WHERE json_extract(body,'$.agentpack_id')=? ORDER BY digest LIMIT 1", &[pack], 2, |row| {
        found = Some((db_string(row)?, db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    let Some((id, body)) = found else {
        return Ok(None);
    };
    decode_tombstone(id, &body).map(Some)
}

fn decode_tombstone(id: String, body: &str) -> Result<Tombstone, Failure> {
    verify(&id, body)?;
    let mut tombstone: Tombstone =
        serde_json::from_str(body).map_err(|_| (400, "invalid registry tombstone object"))?;
    if tombstone.schema != 1
        || !tombstone.id.is_empty()
        || !tombstone.revisions.iter().all(|id| valid_digest(id))
    {
        return Err((400, "invalid registry tombstone object"));
    }
    if !valid_id(&tombstone.agentpack_id) {
        return Err((400, "invalid registry tombstone object"));
    }
    tombstone.id = id;
    Ok(tombstone)
}

pub(super) fn collect_garbage(db: &mut Handle) -> Result<(), Failure> {
    let mut pending = Vec::new();
    bound_rows(db, DB_PREPARE, b"SELECT digest,body FROM registry_tombstones t WHERE
        EXISTS(SELECT 1 FROM registry_objects r WHERE json_extract(r.body,'$.agentpack_id')=json_extract(t.body,'$.agentpack_id'))
        OR EXISTS(SELECT 1 FROM registry_names n WHERE json_extract(n.body,'$.agentpack_id')=json_extract(t.body,'$.agentpack_id'))
        OR EXISTS(SELECT 1 FROM registry_heads h WHERE h.agentpack_id=json_extract(t.body,'$.agentpack_id'))
        OR EXISTS(SELECT 1 FROM registry_bindings b,json_each(t.body,'$.revisions') r WHERE b.revision_id=r.value)
        ORDER BY digest", &[], 2, |row| {
        pending.push((db_string(row)?, db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    for (id, body) in pending {
        let tombstone = decode_tombstone(id, &body)?;
        transaction(db, true, |db| collect(db, &tombstone))?;
    }
    Ok(())
}

fn collect(db: &mut Handle, tombstone: &Tombstone) -> Result<(), Failure> {
    use std::collections::BTreeSet;
    let pack = text_param(&tombstone.agentpack_id);
    let revisions = revisions(db, &pack)?;
    let mut obsolete: BTreeSet<_> = tombstone.revisions.iter().cloned().collect();
    let mut pins = BTreeSet::new();
    for (id, body) in revisions {
        if revision_kind(&id, &body)? {
            return Ok(());
        }
        let record: capture::Revision = serde_json::from_str(&body).map_err(|_| UNAVAILABLE)?;
        if !record.package_ids.iter().all(|id| valid_digest(id)) {
            return Err(UNAVAILABLE);
        }
        obsolete.insert(id);
        pins.extend(record.package_ids);
    }
    for id in obsolete {
        let id = text_param(&id);
        exec(db, &[b"DELETE FROM registry_bindings WHERE revision_id=?1 AND NOT EXISTS (SELECT 1 FROM registry_objects WHERE digest=?1 AND coalesce(json_extract(body,'$.agentpack_id'),'')<>?2)", &id, &pack])?;
        exec(db, &[b"DELETE FROM registry_objects WHERE digest=? AND json_extract(body,'$.agentpack_id')=?", &id, &pack])?;
    }
    for id in pins {
        exec(db, &[b"DELETE FROM registry_objects WHERE digest=?1 AND NOT EXISTS (SELECT 1 FROM registry_objects r, json_each(r.body,'$.package_ids') p WHERE p.value=?1)", &text_param(&id)])?;
    }
    exec(
        db,
        &[
            b"DELETE FROM registry_names WHERE json_extract(body,'$.agentpack_id')=?",
            &pack,
        ],
    )?;
    exec(
        db,
        &[b"DELETE FROM registry_heads WHERE agentpack_id=?", &pack],
    )
}

pub(in crate::gateway) fn delete_library_item(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let saved = call.route.pattern == "DELETE /api/library/packages/{id}";
    if saved && !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    let id = call.param("id")?;
    let deleted = transaction(g.db, true, |db| delete(db, &id, saved));
    match deleted {
        Ok(tombstone) if !saved => super::super::json(tombstone),
        Ok(_) => super::super::json(json!({"removed":true})),
        Err(MISSING) if saved => {
            let trace = g.logs.hook.current.borrow();
            let mut trace = trace.lock().unwrap();
            trace.fail("not_found");
            Ok(super::super::json(json!({"code":"not_found","message":"The Library package was not found.","trace_id":trace.trace_id}))?.with_status_code(404))
        }
        Err(e) => Err(e),
    }
}

fn delete(db: &mut Handle, id: &str, saved: bool) -> Result<Tombstone, Failure> {
    if !valid_id(id) {
        return Err(MISSING);
    }
    let pack = text_param(id);
    if let Some(tombstone) = find_tombstone(db, &pack)? {
        if saved {
            if let Some(revision) = tombstone.revisions.first() {
                let body = scalar(
                    db,
                    b"SELECT body FROM registry_objects WHERE digest=?",
                    &[&text_param(revision)],
                )?
                .ok_or(MISSING)?;
                if revision_kind(revision, &body)? {
                    return Ok(tombstone);
                }
            }
        }
        return Err(MISSING);
    }
    let objects = revisions(db, &pack)?;
    let mut contains_saved = false;
    let mut revisions = Vec::with_capacity(objects.len());
    for (digest, body) in objects {
        contains_saved |= revision_kind(&digest, &body)?;
        revisions.push(digest);
    }
    if revisions.is_empty() || contains_saved != saved {
        return Err(MISSING);
    }
    let mut tombstone = Tombstone {
        id: String::new(),
        schema: 1,
        agentpack_id: id.to_owned(),
        revisions,
        created_at: std::time::SystemTime::now().into(),
    };
    let body = json_string(&tombstone)?;
    tombstone.id = digest(&body);
    exec(
        db,
        &[
            b"INSERT INTO registry_tombstones(digest,body) VALUES (?,?)",
            &text_param(&tombstone.id),
            &text_param(&body),
        ],
    )?;
    exec(
        db,
        &[b"DELETE FROM registry_heads WHERE agentpack_id=?", &pack],
    )?;
    Ok(tombstone)
}

pub(super) fn revision_kind(digest: &str, body: &str) -> Result<bool, Failure> {
    verify(digest, body)?;
    let revision: Value =
        serde_json::from_str(body).map_err(|_| (400, "invalid registry revision JSON"))?;
    if !matches!(
        revision
            .get("schema")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        0 | 1
    ) || !revision["manifest"].is_string()
        || !revision["lock"].is_string()
    {
        return Err((400, "invalid registry revision schema or owner"));
    }
    Ok(revision["saved_package"].is_object())
}

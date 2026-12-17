use super::*;

#[derive(Deserialize, Serialize)]
struct Tombstone {
    id: String,
    schema: u8,
    agentpack_id: String,
    revisions: Vec<String>,
    #[serde(serialize_with = "time")]
    created_at: DateTime<Utc>,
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

fn find_tombstone(db: &mut Handle, pack: &[u8]) -> Result<Option<Tombstone>, Failure> {
    let mut found = None;
    bound_rows(db, DB_PREPARE, b"SELECT digest,body FROM registry_tombstones WHERE json_extract(body,'$.agentpack_id')=? ORDER BY digest LIMIT 1", &[pack], 2, |row| {
        found = Some((db_string(row)?, db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    let Some((id, body)) = found else {
        return Ok(None);
    };
    verify(&id, &body)?;
    let mut tombstone: Tombstone =
        serde_json::from_str(&body).map_err(|_| (400, "invalid registry tombstone object"))?;
    if tombstone.schema != 1
        || !tombstone.id.is_empty()
        || !tombstone.revisions.iter().all(|id| valid_digest(id))
    {
        return Err((400, "invalid registry tombstone object"));
    }
    tombstone.id = id;
    Ok(Some(tombstone))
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
    let mut objects = Vec::new();
    bound_rows(db, DB_PREPARE, b"SELECT digest,body FROM registry_objects WHERE json_extract(body,'$.agentpack_id')=? AND json_type(body,'$.manifest') IS NOT NULL ORDER BY digest", &[&pack], 2, |row| {
        objects.push((db_string(row)?, db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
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
    let body = serde_json::to_string(&tombstone).map_err(|_| UNAVAILABLE)?;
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

fn revision_kind(digest: &str, body: &str) -> Result<bool, Failure> {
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

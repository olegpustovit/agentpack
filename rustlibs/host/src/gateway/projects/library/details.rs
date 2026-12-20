use super::*;

#[derive(Serialize)]
struct Details {
    agentpack: rename::Agentpack,
    revisions: Vec<capture::Revision>,
}

fn details(db: &mut Handle, agentpack: rename::Agentpack) -> Result<Details, Failure> {
    let revisions = agentpack
        .revisions
        .iter()
        .map(|id| capture::revision(db, id))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Details {
        agentpack,
        revisions,
    })
}

pub(in crate::gateway) fn agentpack(
    g: &mut Gateway,
    request: Request,
    call: &Call,
) {
    let id = match call.param("id") {
        Ok(id) => id,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    call.background(g, request, move |_, _| {
        let mut db = sessions::connection().map_err(|_| UNAVAILABLE)?;
        let data = transaction(&mut db, false, |db| {
            let pack = rename::agentpack(db, &id)?;
            details(db, pack)
        })?;
        super::super::json(data)
    });
}

pub(super) fn ids(db: &mut Handle) -> Result<Vec<String>, Failure> {
    let mut ids = Vec::new();
    let sql = b"SELECT DISTINCT json_extract(r.body,'$.agentpack_id') FROM registry_objects r
        WHERE json_type(r.body,'$.manifest')='text' AND json_type(r.body,'$.saved_package') IS NULL
        AND NOT EXISTS(SELECT 1 FROM registry_tombstones t WHERE json_extract(t.body,'$.agentpack_id')=json_extract(r.body,'$.agentpack_id')) ORDER BY 1";
    bound_rows(db, DB_PREPARE, sql, &[], 1, |row| {
        ids.push(db_string(row)?);
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    Ok(ids)
}

pub(in crate::gateway) fn agentpacks(
    g: &mut Gateway,
    request: Request,
    call: &Call,
) {
    let include_revisions = call.arg("include") == Some("revisions");
    call.background(g, request, move |home, _| {
        let mut db = sessions::connection().map_err(|_| UNAVAILABLE)?;
        bootstrap::run(&mut db, home)?;
        transaction(&mut db, false, |db| {
            let mut packs = ids(db)?
                .iter()
                .map(|id| rename::agentpack(db, id))
                .collect::<Result<Vec<_>, _>>()?;
            packs.sort_by(|a, b| a.name.cmp(&b.name));
            if !include_revisions {
                return super::super::json(packs);
            }
            let data = packs
                .into_iter()
                .map(|pack| details(db, pack))
                .collect::<Result<Vec<_>, _>>()?;
            super::super::json(data)
        })
    });
}

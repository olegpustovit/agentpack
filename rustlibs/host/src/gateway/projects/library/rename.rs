use super::*;
use std::collections::BTreeSet;

const BAD_NAME: Failure = (400, "invalid agentpack name");

#[derive(Deserialize, Serialize)]
struct Name {
    id: String,
    object_type: String,
    schema: u8,
    agentpack_id: String,
    name: String,
    node: String,
    #[serde(serialize_with = "time")]
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub(in crate::gateway::projects) struct Agentpack {
    pub id: String,
    pub name: String,
    pub revisions: Vec<String>,
    pub heads: Vec<String>,
}

#[derive(Deserialize)]
struct Revision {
    created_at: DateTime<Utc>,
    #[serde(default)]
    parent_ids: Vec<String>,
    #[serde(default)]
    project: String,
}

pub(super) fn clean(value: &str) -> bool {
    !value.trim().is_empty() && crate::state::obs::redact_text(value) == value
}

fn name(db: &mut Handle, pack: &[u8], project: &str, id: &str) -> Result<String, Failure> {
    let mut names = Vec::new();
    let sql = b"SELECT digest,body FROM registry_names WHERE json_extract(body,'$.agentpack_id')=?";
    bound_rows(db, DB_PREPARE, sql, &[pack], 2, |row| {
        names.push((db_string(row)?, db_string(row)?));
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    let mut latest = None::<Name>;
    for (digest, body) in names {
        verify(&digest, &body)?;
        let invalid = (400, "invalid registry agentpack name object");
        let mut current: Name = serde_json::from_str(&body).map_err(|_| invalid)?;
        if !current.id.is_empty()
            || current.object_type != "agentpack-name"
            || current.schema != 1
            || !clean(&current.name)
            || !clean(&current.node)
            || json_string(&current)? != body
        {
            return Err(invalid);
        }
        current.id = digest;
        if latest.as_ref().is_none_or(|old| {
            (&current.created_at, &current.node, &current.id)
                > (&old.created_at, &old.node, &old.id)
        }) {
            latest = Some(current);
        }
    }
    if let Some(record) = latest {
        return Ok(record.name);
    }
    let legacy = scalar(
        db,
        b"SELECT coalesce(json_extract(body,'$.name'),'') FROM registry_heads WHERE agentpack_id=?",
        &[pack],
    )?;
    Ok(legacy
        .filter(|s| clean(s))
        .or_else(|| {
            Path::new(project)
                .file_name()?
                .to_str()
                .filter(|s| clean(s))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| id.to_owned()))
}

pub(in crate::gateway::projects) fn agentpack(
    db: &mut Handle,
    id: &str,
) -> Result<Agentpack, Failure> {
    if !valid_id(id) {
        return Err(MISSING);
    }
    let pack = text_param(id);
    if delete::find_tombstone(db, &pack)?.is_some() {
        return Err(MISSING);
    }
    let mut refs = Vec::new();
    let mut parents = BTreeSet::new();
    for (digest, body) in revisions(db, &pack)? {
        if delete::revision_kind(&digest, &body)? {
            return Err(MISSING);
        }
        let revision: Revision =
            serde_json::from_str(&body).map_err(|_| (400, "invalid registry revision JSON"))?;
        parents.extend(revision.parent_ids);
        refs.push((revision.created_at, digest, revision.project));
    }
    refs.sort_unstable();
    let project = &refs.first().ok_or(MISSING)?.2;
    let name = name(db, &pack, project, id)?;
    let revisions: Vec<String> = refs.into_iter().map(|(_, id, _)| id).collect();
    let mut heads: Vec<String> = revisions
        .iter()
        .filter(|id| !parents.contains(*id))
        .cloned()
        .collect();
    heads.sort_unstable();
    Ok(Agentpack {
        id: id.into(),
        name,
        revisions,
        heads,
    })
}

pub(in crate::gateway) fn rename_agentpack(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        name: String,
    }
    let input: Input = read(request)?;
    let name = input.name.trim();
    if !clean(name) {
        return Err(BAD_NAME);
    }
    let id = call.param("id")?;
    let renamed = transaction(g.db, true, |db| {
        let mut pack = agentpack(db, &id)?;
        if pack.name == name {
            return Ok(pack);
        }
        let node = hostname::get()
            .ok()
            .and_then(|n| n.into_string().ok())
            .filter(|n| clean(n))
            .unwrap_or_else(|| "unknown".into());
        pack.name = name.into();
        write_name(db, &pack, &node, std::time::SystemTime::now().into())?;
        write_metadata(db, &pack)?;
        Ok(pack)
    })?;
    super::super::json(renamed)
}

pub(super) fn write_name(
    db: &mut Handle,
    pack: &Agentpack,
    node: &str,
    created_at: DateTime<Utc>,
) -> Result<(), Failure> {
    let record = Name {
        id: String::new(),
        object_type: "agentpack-name".into(),
        schema: 1,
        agentpack_id: pack.id.clone(),
        name: pack.name.clone(),
        node: if clean(node) {
            node.into()
        } else {
            "unknown".into()
        },
        created_at,
    };
    let body = json_string(record)?;
    exec(
        db,
        &[
            b"INSERT INTO registry_names(digest,body) VALUES (?,?)",
            &text_param(&digest(&body)),
            &text_param(&body),
        ],
    )
}

pub(super) fn write_metadata(db: &mut Handle, pack: &Agentpack) -> Result<(), Failure> {
    let body = json_string(pack)?;
    exec(db, &[b"INSERT INTO registry_heads(agentpack_id,body) VALUES (?,?) ON CONFLICT(agentpack_id) DO UPDATE SET body=excluded.body WHERE body<>excluded.body", &text_param(&pack.id), &text_param(&body)])
}

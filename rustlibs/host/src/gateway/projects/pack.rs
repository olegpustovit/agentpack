//! Project pack state shared by the gateway and the standalone CLI.
use super::{checkout, *};
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Serialize)]
pub(super) struct Pack {
    location: String,
    state: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    agentpack_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    definition_root: Option<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    heads: Vec<String>,
    added: usize,
    changed: usize,
    removed: usize,
}

impl Pack {
    pub(super) fn from_repository(repo: Option<&Path>) -> Self {
        Self {
            location: if repo.is_some() { "repo" } else { "none" }.into(),
            state: if repo.is_some() { "ejected" } else { "none" },
            agentpack_id: String::new(),
            definition_root: repo.map(Path::to_owned),
            heads: Vec::new(),
            added: 0,
            changed: 0,
            removed: 0,
        }
    }
}

pub(super) fn status(
    db: &mut Handle,
    home: &Path,
    key: &str,
    directory: &Path,
) -> Result<Pack, Failure> {
    let (_, repo) = checkout::definition(directory);
    let mut result = Pack::from_repository(repo);
    if key.is_empty() {
        return Ok(result);
    }
    let Some(row) = scalar(
        db,
        b"SELECT json_array(location, agentpack_id) FROM project_packs WHERE key=?",
        &[&text_param(key)],
    )?
    else {
        return Ok(result);
    };
    let [location, id]: [String; 2] = serde_json::from_str(&row).map_err(|_| UNAVAILABLE)?;
    if !matches!(location.as_str(), "repo" | "agentpack") {
        return Err(UNAVAILABLE);
    }
    let folded = checkout::folded_root(home, key);
    result.heads = heads(db, &id)?;
    result.state = match (location.as_str(), repo) {
        ("agentpack", _) if result.heads.len() > 1 => "conflict",
        ("agentpack", _) => "folded",
        (_, None) => "missing_here",
        _ => "ejected",
    };
    result.location = location;
    result.agentpack_id = id;
    result.definition_root = Some(repo.map_or(folded, Path::to_owned));
    Ok(result)
}

fn heads(db: &mut Handle, id: &str) -> Result<Vec<String>, Failure> {
    let mut heads = Vec::new();
    let sql = b"SELECT r.digest FROM registry_objects r WHERE json_extract(r.body,'$.agentpack_id')=?1 AND json_type(r.body,'$.manifest') IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM registry_tombstones t WHERE json_extract(t.body,'$.agentpack_id')=?1)
        AND NOT EXISTS(SELECT 1 FROM registry_objects c,json_each(c.body,'$.parent_ids') p WHERE json_extract(c.body,'$.agentpack_id')=?1 AND p.value=r.digest)
        ORDER BY r.digest";
    bound_rows(db, DB_PREPARE, sql, &[&text_param(id)], 1, |row| {
        heads.push(db_string(row)?);
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    Ok(heads)
}

pub(crate) fn print_status(home: &Path, workspace: &Path, quiet: bool) -> Result<(), String> {
    let workspace = checkout::canonical(workspace).map_err(|err| err.to_string())?;
    let lib = libraries::load_pinned("db")?;
    let mut db = crate::state::bootstrap::open(home, &lib)?;
    let node = mesh::node_id(&mut db).map_err(|err| err.1)?;
    let key = checkout::key(&workspace, &node).unwrap_or_default();
    let pack = status(&mut db, home, &key, &workspace).map_err(|err| err.1)?;
    if !quiet {
        println!(
            "Key: {key}\nLocation: {} ({})\nDefinition root: {}\nCheckouts:",
            pack.location,
            pack.state,
            pack.definition_root
                .as_deref()
                .map_or_else(String::new, |path| path.display().to_string())
        );
        for path in checkouts(&mut db, &workspace, &node, &key).map_err(|err| err.1)? {
            println!("  {}", path.display());
        }
    }
    Ok(())
}

fn checkouts(
    db: &mut Handle,
    workspace: &Path,
    node: &str,
    key: &str,
) -> Result<Vec<PathBuf>, Failure> {
    if key.is_empty() {
        return Ok(vec![workspace.to_owned()]);
    }
    let mut recent = Vec::from([workspace.to_owned()]);
    let sql = b"SELECT directory FROM (SELECT directory,last_used,id,row_number() OVER (PARTITION BY directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank FROM sessions WHERE node_id=? AND hidden=0 AND transport<>'shell' AND directory<>'' AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0) WHERE rank=1 ORDER BY last_used DESC,id DESC LIMIT 100";
    bound_rows(db, DB_PREPARE, sql, &[&text_param(node)], 1, |row| {
        recent.push(PathBuf::from(db_string(row)?));
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for folder in recent {
        if folder != workspace
            && (protected::background_read_blocked(&folder)
                || checkout::key(&folder, node).as_deref() != Some(key))
        {
            continue;
        }
        let root = checkout::definition(&folder).0.unwrap_or(&folder);
        if !seen.insert(root.to_owned()) {
            continue;
        }
        result.push(root.to_owned());
        if let Some(listing) = checkout::git(root, &["worktree", "list", "--porcelain", "-z"]) {
            for entry in checkout::worktrees(&listing) {
                if entry.path.is_absolute()
                    && !protected::background_read_blocked(entry.path)
                    && seen.insert(entry.path.to_owned())
                {
                    result.push(entry.path.to_owned());
                }
            }
        }
    }
    Ok(result)
}

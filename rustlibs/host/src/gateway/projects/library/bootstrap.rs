use super::*;
use crate::gateway::projects::{checkout, protected::background_read_blocked};
use serde::Deserialize;
use std::{collections::BTreeSet, path::PathBuf, sync::Mutex, time::SystemTime};

pub(super) fn run(db: &mut Handle, home: &Path) -> Result<(), Failure> {
    static BOOTSTRAP: Mutex<()> = Mutex::new(());
    let _guard = BOOTSTRAP.lock().unwrap();
    capture_recent(db, home)?;
    cache_import(db, home)
}

fn capture_recent(db: &mut Handle, home: &Path) -> Result<(), Failure> {
    let node = mesh::node_id(db)?;
    let hostname = hostname::get()
        .map_err(|_| UNAVAILABLE)?
        .to_string_lossy()
        .into_owned();
    let mut recent = Vec::new();
    bound_rows(db, DB_PREPARE, b"SELECT directory,definition_root,mode FROM (SELECT *,row_number() OVER (PARTITION BY directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank FROM sessions WHERE node_id=? AND hidden=0 AND transport<>'shell' AND directory<>'' AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0) WHERE rank=1 ORDER BY last_used DESC,id DESC LIMIT 100", &[&text_param(&node)], 3, |row| {
        recent.push((PathBuf::from(db_string(row)?), PathBuf::from(db_string(row)?), db_string(row)?));
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    if recent.is_empty() {
        return Ok(());
    }
    let key = |path: &Path| checkout::canonical(path).unwrap_or_else(|_| path.to_owned());
    let ids = details::ids(db)?;
    let mut known = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for id in &ids {
        for revision in rename::agentpack(db, id)?.revisions {
            let revision = capture::revision(db, &revision)?;
            if (revision.source_node.is_empty() || revision.source_node == hostname)
                && Path::new(&revision.project).is_absolute()
                && !background_read_blocked(Path::new(&revision.project))
            {
                known.insert(key(Path::new(&revision.project)));
            }
        }
    }
    for (workspace, recorded, mode) in recent {
        if !workspace.is_absolute() || background_read_blocked(&workspace) || !workspace.is_dir() {
            continue;
        }
        let definition = if recorded.as_os_str().is_empty() {
            let Ok(path) = crate::gateway::projects::packages::definition(home, &workspace, &node)
            else {
                continue;
            };
            path
        } else {
            recorded
        };
        if !definition.is_absolute() || background_read_blocked(&definition) {
            continue;
        }
        let definition = key(&definition);
        let workspace = key(&workspace);
        if !seen.insert(definition.clone())
            || known.contains(&definition)
            || known.contains(&workspace)
        {
            continue;
        }
        let hash = digest(&format!(
            "agentpack-library-project-v1\0{hostname}\0{}",
            definition.display()
        ));
        let id = &hash[..32];
        if ids.iter().any(|existing| existing == id)
            || delete::find_tombstone(db, &text_param(id))?.is_some()
        {
            continue;
        }
        let input = capture::Input {
            directory: workspace.to_string_lossy().into_owned(),
            agentpack_id: id.into(),
            mode,
            ..Default::default()
        };
        match capture::capture(db, &definition, &hostname, &input, None) {
            Ok(_) => {
                known.insert(workspace);
                known.insert(definition);
            }
            Err((400, _)) => continue,
            Err(failure) => return Err(failure),
        }
    }
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Cached {
    owner: String,
    repo: String,
    path: String,
    commit: String,
    kind: String,
    source_url: String,
}

fn cache_import(db: &mut Handle, home: &Path) -> Result<(), Failure> {
    type Stamp = (PathBuf, Vec<(SystemTime, u64)>);
    static LAST: Mutex<Option<Stamp>> = Mutex::new(None);
    let cache = home.join("cache");
    let mut stamp = Vec::new();
    for file in ["index.db", "index.db-wal"] {
        match cache.join(file).symlink_metadata() {
            Ok(meta) if meta.is_file() => {
                stamp.push((meta.modified().map_err(|_| UNAVAILABLE)?, meta.len()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && file == "index.db" => {
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(UNAVAILABLE),
        }
    }
    let mut last = LAST.lock().unwrap();
    let current = (cache.clone(), stamp);
    if last.as_ref() == Some(&current) {
        return Ok(());
    }
    let library = libraries::load_pinned("db").map_err(|_| UNAVAILABLE)?;
    let mut index = crate::state::open_plain_read_only(&library, &cache.join("index.db"))
        .map_err(|_| UNAVAILABLE)?;
    let mut pending = Vec::new();
    bound_rows(
        &mut index,
        DB_PREPARE,
        b"SELECT cache_key,body FROM cache_entries ORDER BY cache_key",
        &[],
        2,
        |row| {
            let key = db_string(row)?;
            let value = db_string(row)?;
            if let Ok(value) = serde_json::from_str::<Cached>(&value) {
                pending.push((key, value));
            }
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    let pins: BTreeSet<_> = packages::list(db)?
        .into_iter()
        .map(|pin| (pin.module, pin.commit, pin.cache_key))
        .collect();
    let valid = |word: &str| !matches!(word, "" | "." | "..") && !word.contains(['/', '\\', '\0']);
    transaction(db, true, |db| {
        for (key, entry) in pending {
            if !path_component(&key)
                || !valid(&entry.owner)
                || !valid(&entry.repo)
                || matches!(entry.owner.as_str(), "path" | "local")
                || entry.commit.is_empty()
                || !matches!(entry.kind.as_str(), "plugin" | "skill")
            {
                continue;
            }
            let path = entry.path.replace('\\', "/");
            if !path.is_empty() && path.split('/').any(|part| !valid(part)) {
                continue;
            }
            let root = cache.join(&key);
            if !root.symlink_metadata().is_ok_and(|meta| meta.is_dir()) || !intact(&root) {
                continue;
            }
            let mut module = format!(
                "github.com/{}/{}",
                entry.owner.to_ascii_lowercase(),
                entry.repo.to_ascii_lowercase()
            );
            if !path.is_empty() {
                module.push('/');
                module.push_str(&path);
            }
            if pins.contains(&(module.clone(), entry.commit.clone(), key.clone())) {
                continue;
            }
            let name = path
                .split('/')
                .next_back()
                .filter(|name| !name.is_empty())
                .unwrap_or(&entry.repo);
            let pin = serde_json::json!({"module": module,"commit": entry.commit,"kind":entry.kind,"cache_key":key,
                "url":normalize::metadata(&entry.source_url),"owner":normalize::metadata(&entry.owner),"repo":normalize::metadata(&entry.repo),"path":normalize::metadata(&path),"name":normalize::metadata(name)});
            packages::store_cached(db, pin)?;
        }
        Ok(())
    })?;
    *last = Some(current);
    Ok(())
}

pub(super) fn intact(root: &Path) -> bool {
    [
        "SKILL.md",
        "agentpack.toml",
        ".claude-plugin/plugin.json",
        ".cursor-plugin/plugin.json",
        ".codex-plugin/plugin.json",
        ".omp-plugin/plugin.json",
        ".claude-plugin/marketplace.json",
        ".cursor-plugin/marketplace.json",
        ".agents/plugins/marketplace.json",
        ".omp-plugin/marketplace.json",
    ]
    .into_iter()
    .any(|name| {
        root.join(name)
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file())
    })
}

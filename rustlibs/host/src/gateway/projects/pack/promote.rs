use super::{
    journal::{CHANGED, Journal},
    *,
};
use crate::gateway::projects::library::capture;
use std::collections::BTreeMap;

pub(super) fn resolve(
    db: &mut Handle,
    home: &Path,
    workspace: &Path,
    node: &str,
    expected: Option<&str>,
) -> Result<String, Failure> {
    let raw = checkout::raw_origin(workspace);
    let key = raw.as_ref()
        .map(|raw| checkout::canonical_origin(home, raw.clone()))
        .or_else(|| checkout::local_key(workspace, node));
    if expected.is_some() && key.as_deref() != expected {
        return Err(CHANGED);
    }
    let key = key.unwrap_or_default();
    origin(db, home, workspace, node, &key, || raw)?;
    Ok(key)
}

pub(in crate::gateway::projects) fn origin(
    db: &mut Handle,
    home: &Path,
    workspace: &Path,
    node: &str,
    key: &str,
    raw_origin: impl FnOnce() -> Option<String>,
) -> Result<(), Failure> {
    if key.is_empty() || key.starts_with("local:") || key.starts_with("dir:") {
        return Ok(());
    }
    let Some(common) = checkout::common_dir(workspace) else {
        return Ok(());
    };
    let local = format!("local:{node}:{}", common.display());
    promote(db, home, workspace, node, &local, key)?;
    if let Some(raw) = raw_origin().filter(|origin| origin != key) {
        promote(db, home, workspace, node, &raw, key)?;
    }
    Ok(())
}

pub(in crate::gateway::projects) fn promote(
    db: &mut Handle,
    home: &Path,
    workspace: &Path,
    node: &str,
    old: &str,
    key: &str,
) -> Result<(), Failure> {
    let row = scalar(
        db,
        b"SELECT json_array(location,name) FROM project_packs WHERE key=?",
        &[&text_param(old)],
    )?;
    let Some(row) = row else {
        return rekey_origin(db, old, key);
    };
    let [location, name]: [String; 2] = serde_json::from_str(&row).map_err(|_| UNAVAILABLE)?;
    let old_root = checkout::folded_root(home, old);
    let new_root = checkout::folded_root(home, key);
    let _old_lock = checkout::mutation_lock(home, &old_root).map_err(|_| CHANGED)?;
    let _new_lock = checkout::mutation_lock(home, &new_root).map_err(|_| CHANGED)?;
    let id = keyed_id(key);
    let previous = scalar(
        db,
        b"SELECT agentpack_id FROM project_packs WHERE key=?",
        &[&text_param(key)],
    )?;
    if let Some(previous) = previous {
        if previous != id || super::moves::clean_mirror(&new_root)?.is_none() {
            return Err((
                422,
                "Resolve the existing origin pack before promoting this local pack",
            ));
        }
        // Retry after the new definition was published. Compare the materialized bytes before retiring the old row.
        let old_snapshot = Snapshot::read(&old_root)?;
        let new_snapshot = Snapshot::read(&new_root)?;
        if old_snapshot.manifest != new_snapshot.manifest || old_snapshot.lock != new_snapshot.lock
        {
            return Err((
                422,
                "Resolve the existing origin pack before promoting this local pack",
            ));
        }
    } else {
        let checkout = checkout::definition(workspace).0.unwrap_or(workspace);
        let snapshot = Snapshot::read(&old_root)?;
        let original = Journal::from_snapshot(&old_root, snapshot)?;
        let captured = capture::capture(
            db,
            &old_root,
            node,
            &capture::Input {
                directory: checkout.to_string_lossy().into_owned(),
                agentpack_id: id.clone(),
                name: name.clone(),
                ..Default::default()
            },
            None,
        )?;
        moves::publish_mirror(
            db,
            &new_root,
            &original,
            &captured.revision.id,
            key,
            &id,
            &name,
            &location,
        )?;
    }
    // Bind before retiring the original row so an interrupted promotion can be retried.
    bind_project(db, home, &new_root, workspace, node, key)?;
    transaction(db, true, |db| {
        rekey_rows(db, old, key)?;
        exec(
            db,
            &[b"DELETE FROM project_packs WHERE key=?", &text_param(old)],
        )
    })
}

pub(in crate::gateway::projects) fn rekey_origin(db: &mut Handle, old: &str, current: &str) -> Result<(), Failure> {
    if old == current { return Ok(()); }
    transaction(db, true, |db| rekey_rows(db, old, current))
}

fn rekey_rows(db: &mut Handle, old: &str, current: &str) -> Result<(), Failure> {
    exec(db, &[b"UPDATE sessions SET project_key=?2,project_origin=CASE WHEN project_origin=?1 THEN ?2 ELSE project_origin END WHERE project_key=?1 AND node_id=(SELECT node_id FROM local_node WHERE id=1)", &text_param(old), &text_param(current)])?;
    rekey_apps(db, old, current)
}

fn rekey_apps(db: &mut Handle, old: &str, current: &str) -> Result<(), Failure> {
    let old_param = text_param(old);
    let current_param = text_param(current);
    if scalar(
        db,
        b"SELECT spec FROM project_app_configs WHERE project_key=?",
        &[&old_param],
    )?
    .is_some()
    {
        let from = apps_config::stored_config(db, old)?;
        let into = apps_config::stored_config(db, current)?;
        const CLOCK: &[u8] = br#"SELECT coalesce(max(hlc),0) FROM field_clock WHERE "table"='project_app_configs' AND pk=CAST(json_array(?) AS BLOB)"#;
        let clock =
            |db: &mut Handle, key: &[u8]| integer_query(db, CLOCK, &[key]).map_err(|_| UNAVAILABLE);
        let newer = clock(db, &old_param)? > clock(db, &current_param)?;
        let merge = apps_config::Config {
            apps: merge_maps(&from.apps, &into.apps, newer),
            env: merge_maps(&from.env, &into.env, newer),
        };
        let config = if merge.validate().is_ok() {
            &merge
        } else if newer {
            &from
        } else {
            &into
        };
        exec(db, &[b"INSERT INTO project_app_configs(project_key,spec) VALUES (?,?) ON CONFLICT(project_key) DO UPDATE SET spec=excluded.spec WHERE spec<>excluded.spec", &current_param, &text_param(&json_string(config)?)])?;
        exec(
            db,
            &[
                b"DELETE FROM project_app_configs WHERE project_key=?",
                &old_param,
            ],
        )?;
    }
    exec(db, &[b"INSERT INTO project_app_secret_bindings(project_key,account_id,name,credential_id) SELECT ?2,account_id,name,credential_id FROM project_app_secret_bindings WHERE project_key=?1 ON CONFLICT DO NOTHING", &old_param, &current_param])?;
    exec(
        db,
        &[
            b"DELETE FROM project_app_secret_bindings WHERE project_key=?",
            &old_param,
        ],
    )?;
    exec(db, &[b"UPDATE app_instances SET project_key=?2 WHERE project_key=?1 AND node_id=(SELECT node_id FROM local_node WHERE id=1)", &old_param, &current_param])
}

fn merge_maps<T: Clone>(
    from: &BTreeMap<String, T>,
    into: &BTreeMap<String, T>,
    newer: bool,
) -> BTreeMap<String, T> {
    let (old, new) = if newer { (into, from) } else { (from, into) };
    old.iter()
        .chain(new)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

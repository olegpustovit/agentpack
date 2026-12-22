use super::*;

#[path = "usage_limits.rs"]
mod collect;
pub(super) use collect::{after_turns, refresh, Control};

use crate::state::scan_bound_rows;
use serde::Serialize;
use serde_json::value::RawValue;
use std::{collections::HashMap, sync::LazyLock};

static WORKTREE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[\\/]worktrees[\\/][0-9a-f]{16}[\\/][^\\/]+(?:[\\/]|$)").unwrap()
});

pub(super) fn project<'a>(directory: &'a str, main: &'a str, root: &'a str) -> &'a str {
    if !main.is_empty() {
        main
    } else if !root.is_empty() && WORKTREE.is_match(directory) {
        root
    } else {
        directory
    }
}

pub(super) fn rows<T>(
    db: &mut Handle,
    sql: &str,
    params: &[&[u8]],
    columns: u32,
    mut decode: impl FnMut(&mut &[u8]) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let mut result = Vec::new();
    scan_bound_rows(
        db,
        DB_PREPARE,
        sql.as_bytes(),
        params,
        columns,
        1 << 20,
        |row| {
            result.push(decode(row)?);
            Ok(true)
        },
    )?;
    Ok(result)
}

pub(super) fn local(db: &mut Handle) -> Result<String, String> {
    rows(
        db,
        "SELECT node_id FROM local_node WHERE id=1",
        &[],
        1,
        db_string,
    )?
    .pop()
    .ok_or_else(|| "missing local node".into())
}

fn report_rows(
    db: &mut Handle,
    columns: &[&str],
    from: &str,
    args: &[&[u8]],
) -> Result<Vec<Box<RawValue>>, String> {
    let columns = columns
        .iter()
        .map(|column| {
            let (key, expression) = column.split_once(':').unwrap_or((column, column));
            format!("'{key}',{expression}")
        })
        .collect::<Vec<_>>()
        .join(",");
    rows(
        db,
        &format!("SELECT json_object({columns}) FROM {from}"),
        args,
        1,
        |row| RawValue::from_string(db_string(row)?).map_err(|_| "invalid usage row".into()),
    )
}

#[derive(Serialize)]
struct Report {
    hourly: Vec<Box<RawValue>>,
    sessions: Vec<Box<RawValue>>,
    samples: Vec<Box<RawValue>>,
    coverage: Vec<Value>,
}

const COUNTS: &[&str] = &[
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "cost_micros",
];

pub(super) fn report(g: &mut Gateway, _: &mut Request, call: &Call) -> Result<Reply, Failure> {
    const RANGE: Failure = (
        400,
        "from and to must be Unix seconds, at most 100 days apart",
    );
    let timestamp = |key| {
        call.arg(key)
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or(RANGE)
    };
    let (from, to) = (timestamp("from")?, timestamp("to")?);
    if !matches!(to.checked_sub(from), Some(1..=8_640_000)) {
        return Err(RANGE);
    }
    let viewer = account(g.db, call)?;
    let replication = &g.replication;
    transaction(g.db, false, |db| {
        read_report(db, replication, &viewer.incarnation, from, to)
            .map_err(|_| (500, "usage unavailable"))
    })
    .map(|body| json_response(format!("{body}\n")))
}

fn read_report(
    db: &mut Handle,
    replication: &replication::Replication,
    viewer: &str,
    from: i64,
    to: i64,
) -> Result<String, String> {
    let local = local(db)?;
    let mut coverage = vec![serde_json::json!({"node_id":local,"state":"current"})];
    for node in rows(db, "SELECT node_id FROM registry_peers WHERE removed=0 AND mesh=1 AND node_id<>? ORDER BY node_id", &[&text_param(&local)], 1, db_string)? {
        coverage.push(replication.usage_coverage(&node));
    }
    let mut projects = HashMap::new();
    let worktrees = rows(db, &format!("SELECT node_id,folder_id,directory,worktree_of,definition_root FROM sessions
        WHERE folder_id<>'' AND (worktree_of<>'' OR (definition_root<>'' AND directory LIKE '%worktrees%')) AND {}", saved_sessions::ACCOUNT_VISIBLE), &[&text_param(viewer)], 5,
        |row| Ok((db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?)))?;
    let mut mains = HashMap::new();
    for (node, id, directory, worktree_of, root) in worktrees {
        let main = project(&directory, &worktree_of, &root);
        if main == directory && worktree_of.is_empty() {
            continue;
        }
        let key = (node.clone(), main.to_owned());
        let main_id = match mains.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(rows(db, &format!(
                "SELECT folder_id FROM sessions WHERE node_id=?2 AND directory=?3 AND folder_id<>'' AND worktree_of='' AND {} ORDER BY last_used DESC LIMIT 1",
                saved_sessions::ACCOUNT_VISIBLE), &[&text_param(viewer), &text_param(&node), &text_param(main)], 1, db_string)?
                .pop().unwrap_or_else(|| format!("dir:{main}"))),
        };
        projects.insert((node, id), (main_id.clone(), main.to_owned()));
    }
    let hour_args: &[&[u8]] = &[&integer(from), &integer(to)];
    let hourly = report_rows(
        db,
        &[
            &[
                "hour",
                "node_id",
                "harness",
                "folder_id",
                "model",
                "turns",
                "sessions",
            ][..],
            COUNTS,
            &["agent_ms"],
        ]
        .concat(),
        "usage_hourly WHERE hour>=? AND hour<? ORDER BY hour",
        hour_args,
    )?;
    let sessions = report_rows(db, &[&[
        "id", "node_id", "title", "name", "directory", "folder_id", "harness", "model", "turns",
    ][..], COUNTS, &["started_ms:started_at/1000000", "last_event_ms:last_event_at/1000000"]].concat(),
        &format!("sessions WHERE turns>0 AND started_at<?2 AND last_event_at>=?3 AND {} ORDER BY started_at DESC", saved_sessions::ACCOUNT_VISIBLE),
        &[&text_param(viewer), &integer(to.wrapping_mul(1_000_000_000)), &integer(from.wrapping_mul(1_000_000_000))])?;
    let attribute = |list: Vec<Box<RawValue>>,
                     session: bool|
     -> Result<Vec<Box<RawValue>>, String> {
        if projects.is_empty() {
            return Ok(list);
        }
        list.into_iter()
            .map(|raw| {
                let mut item: Value = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
                let node = item["node_id"].as_str().unwrap_or_default();
                let folder = item["folder_id"].as_str().unwrap_or_default();
                let Some((id, main)) = projects.get(&(node.to_owned(), folder.to_owned())) else {
                    return Ok(raw);
                };
                item["folder_id"] = Value::String(id.clone());
                if session {
                    item["directory"] = Value::String(main.clone());
                }
                serde_json::value::to_raw_value(&item).map_err(|e| e.to_string())
            })
            .collect()
    };
    let samples = report_rows(
        db,
        &[
            "hour",
            "node_id",
            "harness",
            "window_id",
            "used_percent",
            "reset_at",
        ],
        "limit_samples WHERE hour>=? AND hour<? ORDER BY hour",
        hour_args,
    )?;
    serde_json::to_string(&Report {
        hourly: attribute(hourly, false)?,
        sessions: attribute(sessions, true)?,
        samples,
        coverage,
    })
    .map_err(|e| e.to_string())
}

pub(super) fn limits(g: &mut Gateway, _: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let local = local(g.db).map_err(|_| (503, "limits state unavailable"))?;
    let node = call.arg("node").unwrap_or_default();
    if call.arg("cached") != Some("1") {
        collect::schedule(g, &local, node);
    }
    let mut snapshots = Vec::new();
    for (node, mut body) in rows(
        g.db,
        "SELECT node_id,snapshot FROM limits WHERE (?1='' OR node_id=?1) ORDER BY node_id,harness",
        &[&text_param(node)],
        2,
        |row| {
            Ok((
                db_string(row)?,
                serde_json::from_str::<Value>(&db_string(row)?)
                    .map_err(|_| "invalid limit snapshot")?,
            ))
        },
    )
    .map_err(|_| (500, "mesh state unavailable"))?
    {
        let (reachable, last) = g.replication.contact(&node, &local);
        body["node_id"] = Value::String(node);
        body["reachable"] = Value::Bool(reachable);
        if let Some(last) = last {
            body["last_sync"] = serde_json::json!(last);
        }
        snapshots.push(body);
    }
    Ok(json_response(format!(
        "{}\n",
        serde_json::json!({"limits":snapshots})
    )))
}

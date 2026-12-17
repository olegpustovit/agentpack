// GET and DELETE /api/recent: the folders of recent launches, one row per node, folder, harness and mode.
use super::*;

const SELECT: &str = "SELECT {COLUMNS} FROM (
 SELECT *,row_number() OVER (PARTITION BY node_id,directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank
 FROM sessions WHERE hidden=0 AND transport<>'shell' AND directory<>'' AND {ACCOUNT} AND (?2='' OR node_id=?2)) WHERE rank=1 ORDER BY last_used DESC,id DESC LIMIT 100";

#[derive(serde::Serialize)]
pub(in crate::gateway) struct RecentFolder {
    #[serde(flatten)]
    pub session: SessionRow,
    pub available: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unavailable_reason: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub details_deferred: bool,
}

impl RecentFolder {
    // network.RecentFolder.CheckAvailability
    pub(in crate::gateway) fn check(session: SessionRow, explicit: bool) -> Self {
        let mut folder = Self {
            session,
            available: false,
            unavailable_reason: String::new(),
            details_deferred: false,
        };
        if !explicit && paths::requires_user_access(Path::new(&folder.session.directory)) {
            // Keep the saved folder selectable. Actions still validate its current identity.
            folder.details_deferred = true;
            folder.available = !folder.session.folder_id.is_empty();
            if !folder.available {
                folder.unavailable_reason = "Open the folder to check availability".into();
            }
            return folder;
        }
        match presence::folder_id(Path::new(&folder.session.directory)) {
            Err(_) => folder.unavailable_reason = "Folder is missing or inaccessible".into(),
            Ok(id) if id != folder.session.folder_id => {
                folder.unavailable_reason = "Folder changed since its last local launch".into()
            }
            Ok(_) => folder.available = true,
        }
        folder
    }
}

pub(in crate::gateway) fn read(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let node = call.arg("node").unwrap_or_default().to_owned();
    let (local, rows) = transaction(g.db, false, |db| {
        let viewer = account(db, call)?;
        let local = mesh::node_id(db)?;
        let sql = SELECT
            .replace("{COLUMNS}", saved_sessions::COLUMNS)
            .replace("{ACCOUNT}", saved_sessions::ACCOUNT_VISIBLE);
        let mut rows = Vec::new();
        saved_sessions::query_rows(
            db,
            &sql,
            &[&text_param(&viewer.incarnation), &text_param(&node)],
            "",
            |row, _| rows.push(row),
        )?;
        Ok((local, rows))
    })?;
    let folders: Vec<RecentFolder> = rows
        .into_iter()
        .map(|mut row| {
            row.id.clear();
            row.state = Default::default();
            let (reachable, last_sync) = g.replication.contact(&row.node_id, &local);
            row.reachable = reachable;
            row.last_sync = last_sync
                .and_then(|t| t.timestamp_nanos_opt())
                .and_then(saved_sessions::timestamp);
            if row.node_id == local {
                return RecentFolder::check(row, false);
            }
            let reachable = row.reachable;
            RecentFolder {
                session: row,
                available: reachable,
                unavailable_reason: if reachable {
                    String::new()
                } else {
                    "Machine is offline".into()
                },
                details_deferred: false,
            }
        })
        .collect();
    saved_sessions::render(&folders).map(json_response)
}

// DELETE /api/recent hides matching launches on this node.
pub(in crate::gateway) fn forget(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        directory: String,
        #[serde(default)]
        harness: String,
        #[serde(default)]
        mode: String,
    }
    let input: Option<Input> = read_input(request)?;
    let input = input.unwrap_or(Input {
        directory: String::new(),
        harness: String::new(),
        mode: String::new(),
    });
    let directories =
        serde_json::to_string(&[paths::clean(&input.directory)]).map_err(|_| UNAVAILABLE)?;
    let result = exec(g.db, &[b"UPDATE sessions SET hidden=1 WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND directory IN (SELECT value FROM json_each(?1))
        AND (?2='' OR harness=?2) AND (?3='' OR mode=?3)", &text_param(&directories), &text_param(&input.harness), &text_param(&input.mode)]);
    if result.is_err() {
        g.logs.hook.fail_msg("forget recent folder");
    }
    result.map(|()| json_response("{\"forgotten\":true}\n".into()))
}

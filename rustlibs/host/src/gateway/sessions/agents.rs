// Agent reads for the New session sheet: resumable agent sessions and the agent's last snapshot.
use super::*;
use serde::Serialize;

#[derive(Serialize)]
struct AgentSession {
    #[serde(skip_serializing_if = "String::is_empty")]
    node_id: String,
    reachable: bool,
    id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    cwd: String,
}

// GET /api/agent-sessions from replicated rows (meshAgentSessions).
pub(in crate::gateway) fn sessions(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    const READ: Failure = (500, "replicated state unavailable");
    let arg = |name| call.arg(name).unwrap_or_default().to_owned();
    let (directory, harness, mut node) = (arg("directory"), arg("harness"), arg("node"));
    // shortcut: the explicit native listing (Linux, or explicit=1 on macOS) reads each harness's
    // own session store; until those harness ops exist every read uses the replicated rows.
    let (local, rows) = transaction(g.db, false, |db| {
        let viewer = account(db, call)?;
        let local = mesh::node_id(db)?;
        if !directory.is_empty() && node.is_empty() {
            node.clone_from(&local);
        }
        let sql = format!(
            "SELECT {} FROM sessions WHERE hidden=0 AND (transport<>'shell' OR parent_id='')
             AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0 AND {} AND (?2='' OR node_id=?2)
             AND (ended_at=0 OR transport='acp') ORDER BY last_used DESC,id DESC",
            saved_sessions::COLUMNS,
            saved_sessions::ACCOUNT_VISIBLE
        );
        let mut rows = Vec::new();
        saved_sessions::query_rows(db, &sql, &[&text_param(&viewer.incarnation), &text_param(&node)], "", |row, _| rows.push(row))
            .map_err(|_| READ)?;
        Ok((local, rows))
    })
    .inspect_err(|_| g.logs.hook.fail_msg("read agent sessions"))?;
    let directory = (!directory.is_empty()).then(|| paths::clean(&directory));
    let mut seen = std::collections::HashSet::new();
    let mut sessions = Vec::new();
    for row in rows {
        if row.archived_at.is_some()
            || row.agent_session_id.is_empty()
            || directory
                .as_ref()
                .is_some_and(|d| paths::clean(&row.directory) != *d)
            || !harness.is_empty() && row.harness != harness
            || !seen.insert(format!("{}\0{}", row.node_id, row.agent_session_id))
        {
            continue;
        }
        let (reachable, _) = g.replication.contact(&row.node_id, &local);
        sessions.push(AgentSession {
            node_id: row.node_id,
            reachable,
            id: row.agent_session_id,
            title: row.name,
            cwd: row.directory,
        });
    }
    #[derive(Serialize)]
    struct List {
        sessions: Vec<AgentSession>,
    }
    saved_sessions::render(&List { sessions }).map(json_response)
}

// GET /api/agent-snapshot: the newest stored ACP snapshot for an agent, folder and mode.
pub(in crate::gateway) fn snapshot(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    const HAS_CHOICES: &str = "(coalesce(json_array_length(snapshot,'$.config.configOptions'),0)>0
        OR coalesce(json_array_length(snapshot,'$.config.modes.availableModes'),0)>0)";
    let arg = |name| call.arg(name).unwrap_or_default().to_owned();
    let result = transaction(g.db, false, |db| {
        let mut owner = arg("owner");
        if owner.is_empty() || owner == "local" {
            owner = mesh::node_id(db)?;
        }
        let harness = arg("harness");
        let mode = match arg("mode") {
            mode if mode.is_empty() => "default".to_owned(),
            mode => mode,
        };
        let mut found: Option<(String, bool)> = None;
        let sql = format!("SELECT snapshot,{HAS_CHOICES} FROM agent_snapshots
            WHERE node_id=? AND harness=? AND definition_root=? AND mode=? ORDER BY updated_at DESC,agent_version DESC LIMIT 1");
        bound_rows(
            db,
            DB_PREPARE,
            sql.as_bytes(),
            &[
                &text_param(&owner),
                &text_param(&harness),
                &text_param(&arg("definition_root")),
                &text_param(&mode),
            ],
            2,
            |row| {
                found = Some((db_string(row)?, take_integer(row)? != 0));
                Ok(())
            },
        )
        .map_err(|_| UNAVAILABLE)?;
        if !found.as_ref().is_some_and(|(_, options)| *options)
            && call.arg("model_fallback") == Some("1")
        {
            // Commands belong to the exact project, even when its options come from a different one.
            let base = found
                .as_ref()
                .map_or(
                    "{}",
                    |(body, _)| if body.is_empty() { "{}" } else { body.as_str() },
                )
                .to_owned();
            let sql = format!(
                "SELECT json_set(?, '$.config', json_extract(snapshot,'$.config'))
                FROM agent_snapshots WHERE node_id=? AND harness=? AND {HAS_CHOICES}
                ORDER BY updated_at DESC,agent_version DESC LIMIT 1"
            );
            bound_rows(
                db,
                DB_PREPARE,
                sql.as_bytes(),
                &[
                    &text_param(&base),
                    &text_param(&owner),
                    &text_param(&harness),
                ],
                1,
                |row| {
                    found = Some((db_string(row)?, true));
                    Ok(())
                },
            )
            .map_err(|_| UNAVAILABLE)?;
        }
        Ok(found.map(|(body, _)| body))
    });
    match result {
        Ok(Some(body)) => Ok(json_response(
            compact_json(&body).ok_or(UNAVAILABLE)? + "\n",
        )),
        Ok(None) => Ok(json_response("null\n".into())),
        Err(_) => {
            g.logs.hook.fail_msg("read agent snapshot");
            Err((500, "replicated state unavailable"))
        }
    }
}

// What encoding/json writes for a json.RawMessage: compact, with HTML-sensitive characters escaped.
pub(in crate::gateway) fn compact_json(raw: &str) -> Option<String> {
    let value: &serde_json::value::RawValue = serde_json::from_str(raw).ok()?;
    let raw = value.get();
    let mut out = String::with_capacity(raw.len());
    let (mut string, mut escaped) = (false, false);
    for c in raw.chars() {
        if string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => string = false,
                _ => {}
            }
        } else if c.is_ascii_whitespace() {
            continue;
        } else if c == '"' {
            string = true;
        }
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn compact_json_matches_go_raw_message() {
        assert_eq!(
            super::compact_json("{ \"a\" : [1, 2],\n \"b\": \"x <y> & \\\" z\" }").unwrap(),
            r#"{"a":[1,2],"b":"x \u003cy\u003e \u0026 \" z"}"#
        );
        assert!(super::compact_json("{").is_none());
    }
}

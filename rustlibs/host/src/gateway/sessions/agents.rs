// Agent reads for the New session sheet: resumable agent sessions and the agent's last snapshot.
use super::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use worker::conversation::NativeSession;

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

#[derive(Serialize)]
struct List {
    sessions: Vec<AgentSession>,
}

pub(in crate::gateway) fn sessions(g: &mut Gateway, request: Request, call: &Call) {
    let directory = call.arg("directory").unwrap_or_default();
    let node = call.arg("node").unwrap_or_default();
    if directory.is_empty()
        || !node.is_empty()
        || cfg!(target_os = "macos") && call.arg("explicit") != Some("1")
    {
        return call.finish(request, replicated(g, call));
    }
    let Some(harness) = call.arg("harness").filter(|h| !h.is_empty()) else {
        return call.finish(request, Err(UNKNOWN));
    };
    let prepared = (|| {
        let viewer = account(g.db, call)?;
        let directory = paths::clean(directory);
        if !known_directory(g.db, &directory) {
            return Err(UNKNOWN);
        }
        let folder = worker::os::identity(Path::new(&directory)).map_err(|_| UNAVAILABLE)?;
        let local = mesh::node_id(g.db)?;
        let incarnation = text_param(&viewer.incarnation);
        let mut definition = String::new();
        let mut mode = String::new();
        let sql = format!(
            "SELECT definition_root,mode FROM sessions WHERE hidden=0 AND transport<>'shell' AND node_id=?2 AND directory=?3 AND harness=?4 AND {} ORDER BY last_used DESC,id DESC LIMIT 1",
            saved_sessions::ACCOUNT_VISIBLE
        );
        bound_rows(
            g.db,
            DB_PREPARE,
            sql.as_bytes(),
            &[
                &incarnation,
                &text_param(&local),
                &text_param(&directory),
                &text_param(harness),
            ],
            2,
            |row| {
                definition = db_string(row)?;
                mode = db_string(row)?;
                Ok(())
            },
        )
        .map_err(|_| UNAVAILABLE)?;
        let target = harness_target(harness).ok_or(UNAVAILABLE)?;
        Ok((viewer, directory, local, definition, mode, target, folder))
    })();
    let (viewer, directory, local, definition, mode, target, folder) = match prepared {
        Ok(prepared) => prepared,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let Some(slot) = worker_conversation::DispatchSlot::take(&g.sessions.native_lists, 4) else {
        return call.finish(request, Err((503, "too many native session requests")));
    };
    let home = g.archive.home.to_owned();
    let event = Arc::clone(&g.logs.hook.current.borrow());
    if std::thread::Builder::new()
        .name("native-session-list".into())
        .spawn(move || {
            let _slot = slot;
            let result = list_native(&home, directory, definition, mode, target, viewer.owner)
                .and_then(|native| {
                    let mut db = connection()?;
                    let blocked =
                        blocked_native(&mut db, &local, &folder, target, &viewer.incarnation)?;
                    Ok(native
                        .into_iter()
                        .filter(|row| !blocked.contains(&row.id))
                        .map(|row| AgentSession {
                            node_id: local.clone(),
                            reachable: true,
                            id: row.id,
                            title: row.title.unwrap_or_default(),
                            cwd: row.cwd,
                        })
                        .collect())
                })
                .map_err(|cause| {
                    event.lock().unwrap().fail(&cause.to_string());
                    UNAVAILABLE
                });
            let reply = result
                .and_then(|sessions| saved_sessions::render(&List { sessions }).map(json_response))
                .unwrap_or_else(|(status, message)| error(status, message));
            let reply = http::conditional(&request, reply);
            http::respond(request, reply);
        })
        .is_err()
    {
        g.logs
            .hook
            .fail_msg("could not start native session listing");
    }
}

const UNKNOWN: Failure = (400, "choose a recent folder from this node");

fn harness_target(name: &str) -> Option<&'static str> {
    credentials::harnesses::HarnessKind::from_name(name).map(|kind| kind.target_name())
}

fn blocked_native(
    db: &mut Handle,
    node: &str,
    folder: &str,
    target: &str,
    incarnation: &str,
) -> Result<HashSet<String>, String> {
    let sql = format!(
        "SELECT harness,agent_session_id FROM sessions WHERE node_id=?2 AND agent_session_id<>'' AND ((folder_id=?3 AND archived_at>0) OR NOT {})",
        saved_sessions::ACCOUNT_VISIBLE
    );
    let mut blocked = HashSet::new();
    bound_rows(
        db,
        DB_PREPARE,
        sql.as_bytes(),
        &[
            &text_param(incarnation),
            &text_param(node),
            &text_param(folder),
        ],
        2,
        |row| {
            let harness = db_string(row)?;
            let id = db_string(row)?;
            if harness_target(&harness) == Some(target) {
                blocked.insert(id);
            }
            Ok(())
        },
    )?;
    Ok(blocked)
}

fn list_native(
    home: &Path,
    directory: String,
    definition: String,
    mode: String,
    target: &'static str,
    owner: bool,
) -> Result<Vec<NativeSession>, Box<dyn std::error::Error + Send + Sync>> {
    type Key = (PathBuf, String, String, String, &'static str, bool);
    type Cache = HashMap<Key, (Instant, Vec<NativeSession>)>;
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
    let key = (home.to_owned(), directory, definition, mode, target, owner);
    {
        let mut cache = CACHE.lock().unwrap();
        cache.retain(|_, (time, _)| time.elapsed() < Duration::from_secs(30));
        if let Some((_, rows)) = cache.get(&key) {
            return Ok(rows.clone());
        }
    }
    let rows =
        worker::conversation::list_native_sessions(home, &key.1, &key.2, &key.3, target, owner)?;
    CACHE
        .lock()
        .unwrap()
        .insert(key, (Instant::now(), rows.clone()));
    Ok(rows)
}

// GET /api/agent-sessions from replicated rows (meshAgentSessions).
fn replicated(g: &mut Gateway, call: &Call) -> Result<Reply, Failure> {
    const READ: Failure = (500, "replicated state unavailable");
    let arg = |name| call.arg(name).unwrap_or_default().to_owned();
    let (directory, harness, mut node) = (arg("directory"), arg("harness"), arg("node"));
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
        // An open chat shows the settings it runs with, not those of the folder's last chat.
        let session = arg("session");
        if !session.is_empty() {
            let viewer = account(db, call).map_err(|_| UNAVAILABLE)?;
            conversation::readable_session(db, &viewer, &session).map_err(|_| UNAVAILABLE)?;
            let base = found.as_ref().map_or("{}", |(body, _)| body).to_owned();
            if let Some(own) = chat_config(db, &session, &base).map_err(|_| UNAVAILABLE)? {
                found = Some((own, true));
            }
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

// `base` with the settings the chat last reported, or nothing when it has reported none.
fn chat_config(db: &mut Handle, session: &str, base: &str) -> Result<Option<String>, String> {
    let mut found = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT json_set(?,'$.config',json_extract(body,'$.payload')) FROM conversation_events
        WHERE session_id=? AND kind IN ('agent_configuration','config_option_update')
        AND json_type(body,'$.payload.configOptions')='array'
        AND json_type(body,'$.payload._subagent') IS NULL ORDER BY seq DESC LIMIT 1",
        &[&text_param(base), &text_param(session)],
        1,
        |row| {
            found = Some(db_string(row)?);
            Ok(())
        },
    )?;
    Ok(found)
}

#[cfg(test)]
#[test]
fn an_open_chat_reads_its_own_settings() {
    let Some(db) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(std::path::Path::new(&db), "libap_db").unwrap();
    let mut db = crate::state::bootstrap::open(fixture.path(), &lib).unwrap();
    let own = r#"{"seq":1,"kind":"agent_configuration","payload":{"configOptions":[{"id":"model","currentValue":"opus"}]}}"#;
    let helper = r#"{"seq":2,"kind":"config_option_update","payload":{"_subagent":"h","configOptions":[{"id":"model","currentValue":"sonnet"}]}}"#;
    execute(&mut db, DB_EXEC, &[
        b"INSERT INTO conversation_events(session_id,seq,body) VALUES ('main',1,?),('main',2,?)",
        &text_param(own),
        &text_param(helper),
    ])
    .unwrap();
    let base = r#"{"commands":["a"],"config":{"configOptions":[{"id":"model","currentValue":"sonnet"}]}}"#;
    assert_eq!(
        chat_config(&mut db, "main", base).unwrap().unwrap(),
        r#"{"commands":["a"],"config":{"configOptions":[{"id":"model","currentValue":"opus"}]}}"#
    );
    assert_eq!(chat_config(&mut db, "new", base).unwrap(), None);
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

// Bringing a stopped chat back: resume, switching its agent, its agentpack tools, and forks.
use super::*;
use serde::Deserialize;

const NOT_RESUMABLE: Failure = (400, "This chat cannot be resumed.");
const CONFLICT: Failure = (409, "This chat is already running or starting.");

#[derive(serde::Serialize)]
struct Resumed {
    #[serde(flatten)]
    session: SessionRow,
    #[serde(skip_serializing_if = "String::is_empty")]
    queued: String,
}

// POST /api/sessions/{id}/resume
pub(in crate::gateway) fn resume(g: &mut Gateway, mut request: Request, call: &Call) {
    let result = (|| {
        #[derive(Deserialize, Default)]
        #[serde(deny_unknown_fields, default)]
        struct Input {
            text: String,
        }
        let input = read_input::<Option<Input>>(&mut request)?.unwrap_or_default();
        let id = call.param("id")?;
        transaction(g.db, false, |db| authorize_write(db, call, &id).map(drop))?;
        let key = unique_header(&request, "Idempotency-Key")
            .map_err(|_| (400, "invalid prompt ID"))?
            .unwrap_or_default()
            .to_owned();
        if !key.is_empty() && !valid_operation_id(&key) {
            return Err((400, "invalid prompt ID"));
        }
        let (row, launch) = claim(g, &id, &input.text, &key, false)?;
        let queued = if input.text.is_empty() {
            String::new()
        } else {
            key
        };
        Ok((
            saved_sessions::render(&Resumed {
                session: row,
                queued,
            })?,
            launch,
        ))
    })();
    finish(g, request, call, result, "Couldn't resume the chat.");
}

fn finish(
    g: &mut Gateway,
    request: Request,
    call: &Call,
    result: Result<(String, Option<start::Launch>), Failure>,
    failed: &'static str,
) {
    match result {
        Ok((body, launch)) => {
            if let Some(launch) = launch {
                launch.spawn(g);
            }
            call.finish(request, Ok(json_response(body)))
        }
        Err(failure) if failure == UNAVAILABLE => {
            g.logs.hook.fail_msg(failed);
            call.finish(request, Err((500, failed)))
        }
        Err(failure) => call.finish(request, Err(failure)),
    }
}

// claimResume: restart a stopped chat under its own ID; the claim is atomic, so two resumes
// cannot start two workers for one chat.
pub(in crate::gateway) fn claim(
    g: &mut Gateway,
    id: &str,
    prompt: &str,
    key: &str,
    automatic: bool,
) -> Result<(SessionRow, Option<start::Launch>), Failure> {
    let home = g.archive.home.to_owned();
    claim_in(g.db, &home, &g.sessions, id, prompt, key, automatic)
}

pub(in crate::gateway) fn claim_in(
    db: &mut Handle,
    home: &Path,
    sessions: &Sessions,
    id: &str,
    prompt: &str,
    key: &str,
    automatic: bool,
) -> Result<(SessionRow, Option<start::Launch>), Failure> {
    // Whoever claims the chat ends its automatic wait.
    sessions.drop_auto_resume(id);
    let mut row = saved_sessions::lookup(db, id, false, "")?.ok_or((404, "session not found"))?;
    if row.node_id != mesh::node_id(db)? || row.transport != "acp" || row.archived_at.is_some() {
        return Err(NOT_RESUMABLE);
    }
    if !key.is_empty() && !prompt.is_empty() {
        let seen = integer_query(db, b"SELECT EXISTS(SELECT 1 FROM conversation_events WHERE session_id=? AND json_extract(body, '$.payload.queueId')=? AND kind IN ('queued_prompt', 'prompt', 'dequeued_prompt'))", &[&text_param(id), &text_param(key)]).map_err(|_| UNAVAILABLE)?;
        if seen == Some(1) {
            return Ok((row, None));
        }
    }
    if row.ended_at.is_none() {
        if automatic
            || row.conversation_state == "starting"
            || !reaper::retire_dead_agent(db, home, sessions, id).map_err(|_| UNAVAILABLE)?
        {
            return Err(CONFLICT);
        }
    }
    worktrees::restore::restore(db, home, &row).map_err(|_| UNAVAILABLE)?;
    let known = known_directory(db, &row.directory) || known_worktree(db, home, &row.directory);
    if !known {
        return Err((400, "choose a recent folder from this node"));
    }
    // A chat that never got a native session resumes as the fork its start planned.
    let mut fork = None;
    if row.agent_session_id.is_empty() {
        let mut claim = None;
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT fingerprint FROM session_start_requests WHERE session_id=?1
              AND NOT EXISTS (SELECT 1 FROM conversation_events WHERE session_id=?1 AND kind='notice'
                  AND (json_extract(body,'$.payload.code')='moved'
                  OR json_extract(body,'$.payload.code')='harness_changed' AND json_type(body,'$.payload.sessionUpdate') IS NULL))",
            &[&text_param(id)],
            1,
            |cells| {
                claim = Some(start::blob(cells)?);
                Ok(())
            },
        )
        .map_err(|_| UNAVAILABLE)?;
        if let Some(plan) = claim.filter(|c| c.len() > 32) {
            let plan: Value = serde_json::from_slice(&plan[32..]).map_err(|_| UNAVAILABLE)?;
            fork = plan["fork"]
                .as_str()
                .filter(|f| !f.is_empty())
                .map(str::to_owned);
        }
    }
    let now = now_nanos();
    let token = if prompt.is_empty() {
        String::new()
    } else if key.is_empty() {
        start::random_hex(16)?
    } else {
        key.to_owned()
    };
    transaction(db, true, |db| {
        let mut claimed = None;
        bound_rows(db, DB_PREPARE, b"UPDATE sessions SET conversation_state='starting',ended_at=0,closed_at=0,last_used=? WHERE id=? AND ended_at>0 AND archived_at=0 AND (closed_at=0 OR NOT ?) AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING id", &[&integer(now), &text_param(id), &integer(automatic.into())], 1, |cells| {
            claimed = Some(db_string(cells)?);
            Ok(())
        })
        .map_err(|_| UNAVAILABLE)?;
        claimed.ok_or(CONFLICT)?;
        if !prompt.is_empty() {
            start::append_starting(
                db,
                id,
                &serde_json::json!({"text": {"text": prompt}, "queueId": token}),
                now,
            )?;
        }
        Ok(())
    })?;
    row.conversation_state = "starting".into();
    row.ended_at = None;
    row.closed_at = None;
    row.reachable = true;
    row.last_used = saved_sessions::timestamp(now);
    Ok((row, Some(start::Launch::new(id, home, fork))))
}

// knownWorktree: a directory inside a trusted worktree whose main folder is known here.
fn known_worktree(db: &mut Handle, home: &Path, directory: &str) -> bool {
    let roots = worktrees::trusted_workspaces(db, home);
    roots
        .iter()
        .find(|folder| worktrees::git::inside_worktrees(folder, directory))
        .and_then(|folder| worktrees::git::worktree_main(folder, directory).ok())
        .is_some_and(|worktree| known_directory(db, &worktree.main))
}

// POST /api/sessions/{id}/harness hands the chat to another agent, which continues the transcript.
pub(in crate::gateway) fn harness(g: &mut Gateway, mut request: Request, call: &Call) {
    let result = (|| {
        #[derive(Deserialize, Default)]
        #[serde(deny_unknown_fields, default)]
        struct Input {
            harness: String,
        }
        let input = read_input::<Option<Input>>(&mut request)?.unwrap_or_default();
        if !matches!(
            input.harness.as_str(),
            "claude" | "codex" | "opencode" | "cursor" | "agent" | "grok" | "omp" | "agy"
        ) {
            return Err((400, "unknown agent"));
        }
        let id = call.param("id")?;
        transaction(g.db, false, |db| authorize_write(db, call, &id).map(drop))?;
        let row =
            saved_sessions::lookup(g.db, &id, false, "")?.ok_or((404, "session not found"))?;
        if row.transport != "acp" || row.archived_at.is_some() {
            return Err(NOT_RESUMABLE);
        }
        if row.ended_at.is_none() {
            if let Some(record) = worker_record(g.archive.home, &id)? {
                stop_and_wait(g.db, &record, &id).map_err(|_| UNAVAILABLE)?;
            }
        }
        transaction(g.db, true, |db| switch_harness(db, &id, &input.harness))?;
        let (row, launch) = claim(g, &id, "", "", false)?;
        Ok((saved_sessions::render(&row)?, launch))
    })();
    finish(
        g,
        request,
        call,
        result,
        "Couldn't switch the chat's agent.",
    );
}

fn switch_harness(db: &mut Handle, id: &str, harness: &str) -> Result<(), Failure> {
    let now = now_nanos();
    let id = text_param(id);
    let seq = integer_query(db, b"UPDATE sessions SET harness=?,agent_session_id='',agent_capabilities='',last_seq=last_seq+1,last_event_at=?
        WHERE id=? AND ended_at>0 AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING last_seq",
        &[&text_param(harness), &integer(now), &id]).map_err(|_| UNAVAILABLE)?.ok_or(CONFLICT)?;
    let body = serde_json::json!({"seq":seq,"ts":now / 1_000_000,"kind":"notice","payload":{"code":"harness_changed","title":"Switched coding agents"}}).to_string();
    exec(db, &[b"INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", &id, &integer(seq), &text_param(&body)])
}

#[test]
fn switching_harness_records_the_boundary_after_the_original_chat() {
    let Some(path) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(Path::new(&path), "libap_db").unwrap();
    let mut db = crate::state::bootstrap::open(home.path(), &lib).unwrap();
    exec(&mut db, &[b"INSERT INTO sessions(id,directory,harness,agent_session_id,last_seq,ended_at,node_id)
        SELECT 'chat','/test','codex','old-native',9,1,node_id FROM local_node"]).unwrap();
    transaction(&mut db, true, |db| switch_harness(db, "chat", "claude")).unwrap();
    assert_eq!(integer_query(&mut db, b"SELECT count(*) FROM sessions s JOIN conversation_events e ON s.id=e.session_id AND s.last_seq=e.seq
        WHERE s.id='chat' AND s.harness='claude' AND s.agent_session_id='' AND e.seq=10 AND e.kind='notice'
        AND json_extract(e.body,'$.payload.code')='harness_changed'", &[]).unwrap(), Some(1));
}

// POST /api/sessions/{id}/tools turns the chat's agentpack tools on or off.
pub(in crate::gateway) fn tools(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize, Default)]
    #[serde(deny_unknown_fields, default)]
    struct Input {
        enabled: bool,
    }
    let input = read_input::<Option<Input>>(request)?.unwrap_or_default();
    let id = call.param("id")?;
    transaction(g.db, false, |db| authorize_write(db, call, &id).map(drop))?;
    let mut changed = None;
    let result = bound_rows(g.db, DB_PREPARE, b"UPDATE sessions SET tools=? WHERE id=? AND transport='acp' AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING id", &[&integer(input.enabled.into()), &text_param(&id)], 1, |cells| {
        changed = Some(db_string(cells)?);
        Ok(())
    });
    if result.is_err() {
        g.logs.hook.fail_msg("change agentpack tools");
        return Err((500, "Couldn't change agentpack tools."));
    }
    changed.ok_or((404, "chat not found on this machine"))?;
    Ok(json_response(format!("{{\"tools\":{}}}\n", input.enabled)))
}

// POST /api/sessions/{id}/fork starts a new chat from the native session of this one.
pub(in crate::gateway) fn fork(g: &mut Gateway, mut request: Request, call: &Call) {
    let result = (|| {
        let id = call.param("id")?;
        let source = saved_sessions::lookup(g.db, &id, false, "")?
            .filter(|row| {
                row.archived_at.is_none() && mesh::node_id(g.db).is_ok_and(|n| n == row.node_id)
            })
            .ok_or((404, "session unavailable"))?;
        if source.transport != "acp" || source.agent_session_id.is_empty() {
            return Err((
                400,
                "only ACP sessions with a native session ID can be forked",
            ));
        }
        transaction(g.db, false, |db| authorize_write(db, call, &id).map(drop))?;
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Input {
            id: String,
            parent_id: String,
            name: String,
        }
        // Agentpack tools can set a helper's parent and display name.
        let mut body = Vec::new();
        request
            .as_reader()
            .take((4 << 10) + 1)
            .read_to_end(&mut body)
            .map_err(|_| (400, "invalid request"))?;
        let input: Input = if body.iter().all(u8::is_ascii_whitespace) {
            Input::default()
        } else {
            serde_json::Deserializer::from_slice(&body)
                .into_iter()
                .next()
                .and_then(Result::ok)
                .ok_or((400, "invalid request"))?
        };
        let name = normalize_name(&input.name)?;
        let new_id = if input.id.is_empty() {
            format!("session-{}", start::random_hex(16)?)
        } else {
            input.id
        };
        start::claim_fork(
            g,
            call,
            start::Fork {
                id: new_id,
                directory: source.directory.clone(),
                harness: source.harness.clone(),
                mode: source.mode.clone(),
                parent_id: input.parent_id,
                name,
                tools: source.tools,
                session: source.agent_session_id.clone(),
                definition_root: source.definition_root.clone(),
                keep_native_subagents: source.keep_native_subagents,
                code_mode: source.code_mode(),
                replace_shell: source.replace_shell,
                account_private: source.is_account_private(),
            },
        )
    })();
    finish(g, request, call, result, "gateway operation failed");
}

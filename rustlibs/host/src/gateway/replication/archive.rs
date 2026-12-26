use super::*;
use std::fs;

fn open(home: &Path, create: bool) -> Result<Handle, String> {
    let path = home.join("archive.db");
    let fresh = !lifecycle::regular(&path).map_err(|e| e.to_string())?;
    if fresh {
        if !create {
            return Err("archive.db is missing; restore it before moving more history".into());
        }
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&path).map_err(|e| e.to_string())?;
    }
    #[cfg(windows)]
    crate::platform::private_file(&path, false)?;
    let lib = libraries::load_pinned("db")?;
    let mut archive = lib.allocate()?;
    execute(
        &mut archive,
        1,
        &[path.as_os_str().as_encoded_bytes(), &[2]],
    )?;
    execute(
        &mut archive,
        DB_EXEC,
        &[b"PRAGMA busy_timeout(5000); PRAGMA synchronous(FULL)"],
    )?;
    if fresh {
        execute(
            &mut archive,
            DB_EXEC,
            &[
                b"CREATE TABLE conversation_events(session_id TEXT NOT NULL, seq INTEGER NOT NULL,
            body TEXT NOT NULL, PRIMARY KEY(session_id,seq))",
            ],
        )?;
    }
    if strings(&mut archive, "PRAGMA quick_check", &[], 1)? != [["ok"]]
        || scalar(
            &mut archive,
            "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'
            AND (type IN ('table','trigger','view'))",
            &[],
        )? != 1
        || scalar(
            &mut archive,
            r#"SELECT count(*)=3 AND min("notnull" AND (cid,name,upper(type),pk) IN ((0,'session_id','TEXT',1),(1,'seq','INTEGER',2),(2,'body','TEXT',0))) FROM pragma_table_info('conversation_events')"#,
            &[],
        )? != 1
    {
        return Err("archive schema or integrity check failed".into());
    }
    Ok(archive)
}
fn hashes(id: &str, body: &str) -> Result<HashSet<String>, String> {
    if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\', ':']) {
        return Err("invalid archive session".into());
    }
    let event: Value = serde_json::from_str(body).map_err(|_| "invalid archived event body")?;
    let p = &event["payload"];
    let mut refs = Vec::new();
    match event["kind"].as_str() {
        Some(
            kind @ ("prompt"
            | "user_prompt"
            | "user_message_chunk"
            | "agent_message_chunk"
            | "rich_block"),
        ) => {
            if !p["image"].is_null() {
                refs.push(&p["image"])
            }
            if kind == "rich_block" && !p["html"].is_null() {
                refs.push(&p["html"])
            }
            if let Some(images) = p["images"].as_array() {
                refs.extend(images)
            } else if !p["images"].is_null() {
                return Err("invalid archived images".into());
            }
            if !p["resource_link"].is_null()
                && (matches!(kind, "prompt" | "user_prompt")
                    || p["resource_link"]["blob"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty()))
            {
                refs.push(&p["resource_link"])
            }
        }
        Some("tool_call" | "tool_call_update") => {
            if let Some(items) = p["content"].as_array() {
                for item in items {
                    if item["type"] == "content"
                        && item["content"]["type"] == "image"
                        && !item["content"]["blob"].is_null()
                    {
                        refs.push(&item["content"])
                    }
                }
            }
        }
        _ => (),
    }
    let mut hashes = HashSet::new();
    for item in refs {
        let sha = item["blob"]
            .as_str()
            .and_then(|s| s.strip_prefix("sha256:"))
            .filter(|s| cache::digest(s))
            .ok_or("invalid archived blob reference")?;
        hashes.insert(sha.into());
    }
    Ok(hashes)
}
fn references(home: &Path, id: &str, body: &str) -> Result<HashSet<String>, String> {
    let refs = hashes(id, body)?;
    for hash in &refs {
        let sha = hash.as_str();
        let mut path = home.to_owned();
        for part in ["network", "sessions", id, "blobs", sha] {
            path.push(part);
            let meta = fs::symlink_metadata(&path).map_err(|_| "archived attachment missing")?;
            if meta.is_symlink() || part == sha && (!meta.is_file() || meta.len() > 20 << 20) {
                return Err("invalid archived attachment".into());
            }
        }
        if hex(&Sha256::digest(
            fs::read(path).map_err(|_| "archive attachment unavailable")?,
        )) != sha
        {
            return Err("archive attachment checksum mismatch".into());
        }
    }
    Ok(refs)
}
fn prepare(db: &mut Handle, home: &Path, id: &str, refs: HashSet<String>) -> Result<(), String> {
    if refs.is_empty() {
        return Ok(());
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        || matches!(id, "" | "." | "..")
    {
        return Err("invalid archive session".into());
    }
    let mut path = home.to_owned();
    for part in ["network", "sessions", id, "blobs"] {
        path.push(part);
        if !path.try_exists().map_err(|e| e.to_string())? {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&path)
                    .map_err(|e| e.to_string())?;
            }
            #[cfg(windows)]
            crate::platform::private_directory(&path)?;
        }
        if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err("invalid archive directory".into());
        }
    }
    for sha in refs {
        let dest = path.join(&sha);
        let hash = text_param(&sha);
        let session = text_param(id);
        if !lifecycle::regular(&dest).map_err(|e| e.to_string())? {
            let holders = strings(
                db,
                "SELECT node_id FROM blob_locations WHERE sha=?
                AND session_id=?2 UNION SELECT node_id FROM sessions
                WHERE id=?2",
                &[&hash, &session],
                1,
            )?;
            let resolve = mesh::resolve(db);
            let client = lifecycle::local_client(Duration::from_secs(10));
            for row in holders {
                if mesh::enrolled(db, &row[0]) != Ok(true) {
                    continue;
                }
                let Some(addr) = resolve(&row[0]) else {
                    continue;
                };
                let Ok(mut response) = client
                    .get(format!("http://{addr}/api/sessions/{id}/blobs/{sha}"))
                    .call()
                else {
                    continue;
                };
                if response.status().as_u16() != 200 {
                    continue;
                }
                let Ok(data) = response
                    .body_mut()
                    .with_config()
                    .limit(20 << 20)
                    .read_to_vec()
                else {
                    continue;
                };
                if hex(&Sha256::digest(&data)) == sha {
                    lifecycle::publish_private(&dest, &data)?;
                    break;
                }
            }
        }
        let meta = dest
            .symlink_metadata()
            .map_err(|_| "archive attachment unavailable")?;
        if !meta.is_file()
            || meta.len() > 20 << 20
            || hex(&Sha256::digest(fs::read(&dest).map_err(|e| e.to_string())?)) != sha
        {
            return Err("archive attachment checksum mismatch".into());
        }
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT INTO blob_locations(sha,node_id,session_id,size) VALUES(?,(SELECT node_id
                FROM local_node),?,?) ON CONFLICT(sha,node_id) DO UPDATE
                SET session_id=excluded.session_id,size=excluded.size
                WHERE session_id<>excluded.session_id OR size<>excluded.size",
                &hash,
                &session,
                &integer(meta.len() as i64),
            ],
        )?;
    }
    Ok(())
}
pub(super) fn validate(db: &mut Handle, home: &Path, empty: bool) -> Result<(), String> {
    let rows = strings(
        db,
        "SELECT id,CAST(archived_seq AS TEXT) FROM sessions WHERE archived_at>0 ORDER BY id",
        &[],
        2,
    )?;
    if empty && !rows.is_empty() {
        return Err("cannot use --empty while archived sessions exist".into());
    }
    let mut archive = open(home, empty)?;
    for row in rows {
        let id = &row[0];
        let want = row[1]
            .parse::<i64>()
            .map_err(|_| "invalid archived sequence")?;
        let have = scalar(
            &mut archive,
            "SELECT coalesce(max(seq),0) FROM conversation_events WHERE session_id=?",
            &[&text_param(id)],
        )?;
        if have < want {
            return Err(format!(
                "archive history is incomplete for {id} ({have} of {want})"
            ));
        }
        let mut pending = HashSet::new();
        scan_bound_rows(
            &mut archive,
            DB_PREPARE,
            b"SELECT body FROM conversation_events WHERE session_id=?",
            &[&text_param(id)],
            1,
            FRAME,
            |row| {
                pending.extend(hashes(id, &db_string(row)?)?);
                Ok(true)
            },
        )?;
        prepare(db, home, id, pending.clone())?;
        remember(db, id, pending)?;
    }
    Ok(())
}
fn ready(db: &mut Handle) -> Result<bool, String> {
    Ok(scalar(
        db,
        "SELECT count(*) FROM mesh_settings WHERE key IN ('main_node','archive_node')
        AND value=(SELECT node_id FROM local_node WHERE id=1)",
        &[],
    )? == 2)
}
fn remember(db: &mut Handle, id: &str, hashes: HashSet<String>) -> Result<(), String> {
    for sha in hashes {
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT OR IGNORE INTO archive_blobs(session_id,sha) VALUES (?,?)",
                &text_param(id),
                &text_param(&sha),
            ],
        )?;
    }
    Ok(())
}
fn clock(db: &mut Handle, pk: &[u8]) -> Result<Option<Value>, String> {
    let mut out = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT clock FROM archive_event_clocks WHERE pk=?",
        &[pk],
        1,
        |row| {
            let v: Value =
                serde_json::from_str(&db_string(row)?).map_err(|_| "invalid archive clock")?;
            if !v["version"].as_i64().is_some_and(|x| x >= 0)
                || !v["site"]
                    .as_str()
                    .and_then(|s| decode(s).ok())
                    .is_some_and(|v| v.len() == 16)
            {
                return Err("invalid archive clock".into());
            }
            out = Some(v);
            Ok(())
        },
    )?;
    Ok(out)
}
fn put_clock(db: &mut Handle, pk: &[u8], stamp: &Value) -> Result<(), String> {
    execute(
        db,
        DB_EXEC,
        &[
            b"INSERT INTO archive_event_clocks(pk,clock) VALUES (?,?)
            ON CONFLICT(pk) DO UPDATE SET clock=excluded.clock
            WHERE clock<>excluded.clock",
            pk,
            &text_param(&stamp.to_string()),
        ],
    )
}
const PUT: &[u8] = b"INSERT INTO conversation_events(session_id,seq,body)
    VALUES (?,?,?) ON CONFLICT(session_id,seq) DO UPDATE
    SET body=excluded.body WHERE body<>excluded.body";
fn drain(db: &mut Handle, archive: &mut Handle, home: &Path, key: &str) -> Result<(), String> {
    let key_param = text_param(key);
    let Some(row) = strings(
        db,
        "SELECT edit,body FROM archive_edits WHERE id=?",
        &[&key_param],
        2,
    )?
    .pop() else {
        return Ok(());
    };
    let (meta, body) = (&row[0], &row[1]);
    let invalid = "invalid archived edit";
    let edit: Value = serde_json::from_str(meta).map_err(|_| invalid)?;
    let raw = decode(edit["pk"].as_str().ok_or(invalid)?)?;
    let (id, seq) = migrations::event_key(&raw)?;
    let pk = blob(json!([id, seq]).to_string().as_bytes());
    let deleted = edit["deleted"].as_bool().ok_or(invalid)?;
    let cl = edit["cl"].as_i64().ok_or(invalid)?;
    let ver = edit["version"].as_i64().ok_or(invalid)?;
    let node = edit["node"].as_str().unwrap_or_default();
    if seq < 1
        || ver < 0
        || cl < 1
        || deleted != (cl % 2 == 0)
        || edit["session"] != id
        || decode(edit["site"].as_str().ok_or(invalid)?)?.len() != 16
        || key != hex(&Sha256::digest(format!("{meta}\0{body}")))
        || !deleted && !serde_json::from_str::<Value>(body).is_ok_and(|v| v["seq"] == seq)
    {
        return Err(invalid.into());
    }
    let old = clock(db, &pk)?.unwrap_or_default();
    let prior = old["version"].as_i64().unwrap_or_default();
    let author = old["node"].as_str().unwrap_or_default();
    let session = text_param(&id);
    let number = integer(seq);
    let newer = if author.is_empty() && node.is_empty() {
        let saved = strings(archive, "SELECT coalesce((SELECT body FROM conversation_events WHERE session_id=? AND seq=?),'')", &[&session, &number], 1)?;
        (
            cl,
            ver,
            body,
            decode(edit["site"].as_str().ok_or(invalid)?)?,
        ) > (
            old["cl"].as_i64().unwrap_or_default(),
            prior,
            &saved[0][0],
            decode(old["site"].as_str().unwrap_or_default())?,
        )
    } else {
        (ver, node) > (prior, author)
    };
    if newer && !(deleted && edit["site"] == old["pruned_by"]) {
        if !deleted {
            remember(db, &id, references(home, &id, body)?)?;
        }
        let proof = old["pruned_by"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or(site(db)?);
        put_clock(
            db,
            &pk,
            &json!({"cl":cl,"version":ver,"site":edit["site"],"node":node,"hash":hex(&Sha256::digest(body.as_bytes())),"pruned_by":proof}),
        )?;
        atomic(archive, |target| {
            if deleted {
                execute(
                    target,
                    DB_EXEC,
                    &[
                        b"DELETE FROM conversation_events WHERE session_id=? AND seq=?",
                        &session,
                        &number,
                    ],
                )
            } else {
                execute(
                    target,
                    DB_EXEC,
                    &[PUT, &session, &number, &text_param(body)],
                )
            }
        })?;
    }
    execute(
        db,
        DB_EXEC,
        &[b"DELETE FROM archive_edits WHERE id=?", &key_param],
    )
}
pub(super) fn move_session(
    db: &mut Handle,
    archive: &mut Handle,
    home: &Path,
    id: &str,
    cutoff: i64,
    now: i64,
) -> Result<(), String> {
    let session = text_param(id);
    let mut state = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT last_seq,archived_at FROM sessions WHERE id=?
            AND (archived_at>0 OR (last_event_at>0 AND last_event_at<?))
            AND transport='acp' AND hidden=0 AND NOT (ended_at=0
            AND conversation_state IN ('working','needs_you'))",
        &[&session, &integer(cutoff)],
        2,
        |row| {
            state = Some((take_integer(row)?, take_integer(row)?));
            Ok(())
        },
    )?;
    let Some((last, at)) = state else {
        return Ok(());
    };
    let high = scalar(
        db,
        "SELECT coalesce(max(seq),0) FROM conversation_events WHERE session_id=?",
        &[&session],
    )?;
    let saved = if at == 0 {
        0
    } else {
        scalar(
            archive,
            "SELECT coalesce(max(seq),0) FROM conversation_events WHERE session_id=?",
            &[&session],
        )?
    };
    if last == 0 || high == 0 || high.max(saved) != last || at > 0 && saved == 0 {
        return Ok(());
    }
    let local = site(db)?;
    let mut stamps = Vec::new();
    let mut hashes = HashSet::new();
    // The state writer lock protects this one session through archive commit and prune.
    atomic(archive, |target| {
        if at == 0 {
            execute(
                target,
                DB_EXEC,
                &[
                    b"DELETE FROM conversation_events WHERE session_id=?",
                    &session,
                ],
            )?;
        }
        scan_bound_rows(
            db,
            DB_PREPARE,
            b"SELECT e.seq,e.body,f.pk,f.hlc,f.node,f.origin
            FROM conversation_events e LEFT JOIN event_clock f
            ON f.pk=CAST(json_array(e.session_id,e.seq) AS BLOB)
            AND NOT f.deleted WHERE e.session_id=? ORDER BY e.seq",
            &[&session],
            6,
            FRAME,
            |row| {
                let seq = take_integer(row)?;
                let body = db_string(row)?;
                let pk = blob(db_string(row)?.as_bytes());
                let version = take_integer(row)?;
                let node = db_string(row)?;
                let origin = B64.encode(take_cell::<16>(row, 4)?);
                stamps.push((pk, seq, body, version, node, origin));
                Ok(true)
            },
        )?;
        for (pk, seq, body, version, node, origin) in &stamps {
            let mut stamp = json!({"cl":1,"version":version,"site":origin,"node":node,"hash":hex(&Sha256::digest(body.as_bytes())),"pruned_by":local});
            let mut copy = true;
            if let Some(mut old) = clock(db, pk)? {
                if (*version, node.as_str())
                    <= (
                        old["version"].as_i64().ok_or("invalid archived version")?,
                        old["node"].as_str().unwrap_or_default(),
                    )
                    && at != 0
                {
                    old["pruned_by"] = json!(local);
                    stamp = old;
                    copy = false
                }
            }
            if copy {
                hashes.extend(references(home, id, body)?);
                execute(
                    target,
                    DB_EXEC,
                    &[PUT, &session, &integer(*seq), &text_param(body)],
                )?;
                if scalar(
                    target,
                    "SELECT EXISTS(SELECT 1 FROM conversation_events
                        WHERE session_id=? AND seq=? AND body=?)",
                    &[&session, &integer(*seq), &text_param(body)],
                )? != 1
                {
                    return Err("archive verification failed".into());
                }
            }
            put_clock(db, pk, &stamp)?;
        }
        if scalar(
            target,
            "SELECT coalesce(max(seq),0) FROM conversation_events WHERE session_id=?",
            &[&session],
        )? != last
        {
            return Err("incomplete archive tail".into());
        }
        Ok(())
    })?;
    remember(db, id, hashes)?;
    execute(
        db,
        DB_EXEC,
        &[
            b"UPDATE sessions SET archived_seq=? WHERE id=?",
            &integer(last),
            &session,
        ],
    )?;
    execute(db, DB_EXEC, &[b"UPDATE sync_meta SET prune=1 WHERE id=1"])?;
    execute(
        db,
        DB_EXEC,
        &[
            b"DELETE FROM conversation_events WHERE session_id=?",
            &session,
        ],
    )?;
    execute(db, DB_EXEC, &[b"UPDATE sync_meta SET prune=0 WHERE id=1"])?;
    execute(
        db,
        DB_EXEC,
        &[
            b"DELETE FROM conversation_checkpoints WHERE session_id=?",
            &session,
        ],
    )?;
    if at == 0 {
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE sessions SET archived_at=? WHERE id=?",
                &integer(now),
                &session,
            ],
        )?;
    }
    Ok(())
}
const UNAVAILABLE_ARCHIVE: Failure = (503, "archive unavailable");
pub(in crate::gateway) fn route(
    g: &mut Gateway,
    call: &Call,
    request: &Request,
) -> Result<Option<SocketAddr>, Failure> {
    if g.lifecycle.is_none() {
        return Ok(None);
    }
    let id = call.param("id")?;
    let Some(session) = saved_sessions::lookup(g.db, &id, false, "")? else {
        return Ok(None);
    };
    if session.archived_at.is_none() {
        return Ok(None);
    }
    if !session.readable(&account(g.db, call)?) {
        return Err((404, "session not found"));
    }
    if call
        .arg("node")
        .is_some_and(|s| !s.is_empty() && s != session.node_id)
    {
        return Err((400, "session belongs to another node"));
    }
    if ready(g.db).map_err(|_| UNAVAILABLE_ARCHIVE)? {
        let pending = scalar(
            g.db,
            "SELECT EXISTS(SELECT 1 FROM conversation_events
                WHERE session_id=?1) OR EXISTS(SELECT 1 FROM archive_edits
                WHERE json_extract(edit,'$.session')=?1)",
            &[&text_param(&id)],
        )
        .map_err(|_| UNAVAILABLE_ARCHIVE)?;
        if pending != 0 {
            run(g.db, g.archive.home).map_err(|_| UNAVAILABLE_ARCHIVE)?;
        }
        return Ok(None);
    }
    if request
        .headers()
        .iter()
        .any(|h| h.field.equiv("X-Agentpack-Archive-Proxy"))
    {
        return Ok(None);
    }
    let Some(main) = remote(g.db).map_err(|_| UNAVAILABLE_ARCHIVE)? else {
        return Ok(None);
    };
    Ok(mesh::resolve(g.db)(&main))
}
fn remote(db: &mut Handle) -> Result<Option<String>, String> {
    let row = strings(
        db,
        "SELECT value FROM mesh_settings WHERE key='main_node'
        AND value<>'' AND value<>(SELECT node_id FROM local_node)
        AND value=(SELECT value FROM mesh_settings WHERE key='archive_node')
        AND value IN (SELECT node_id FROM registry_peers
        WHERE removed=0 AND mesh=1)",
        &[],
        1,
    )?
    .pop();
    Ok(row.map(|mut fields| fields.remove(0)))
}
pub(in crate::gateway) fn forward(
    g: &mut Gateway,
    request: Request,
    call: &Call,
    addr: SocketAddr,
) {
    let Some(slot) = worker_conversation::DispatchSlot::take(&g.replication.streams, 32) else {
        return call.finish(request, Err(UNAVAILABLE_ARCHIVE));
    };
    let path = request.url().split('?').next().unwrap_or_default();
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            call.query
                .iter()
                .filter(|(k, _)| k != "node")
                .map(|(k, v)| (k, v)),
        )
        .finish();
    let url = format!("http://{addr}{path}?{query}");
    let accept = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Accept"))
        .map(|h| h.value.to_string())
        .unwrap_or_default();
    let logs = g.logs.hook.logs.clone();
    std::thread::spawn(move || {
        let _slot = slot;
        let result = lifecycle::local_client(Duration::from_secs(5))
            .get(url)
            .header("X-Agentpack-Archive-Proxy", "1")
            .header("Accept", &accept)
            .call();
        let Some(response) = result.ok().filter(|r| r.status().as_u16() == 200) else {
            let _ = request.respond(error(503, "archive unavailable"));
            return;
        };
        let mut headers = Vec::new();
        for key in [
            "Content-Type",
            "Cache-Control",
            "X-Agentpack-Truncated",
            "X-Agentpack-Archive-Main",
        ] {
            if let Some(value) = response.headers().get(key) {
                if let Ok(header) = Header::from_bytes(key, value.as_bytes()) {
                    headers.push(header)
                }
            }
        }
        let response = Response::new(
            StatusCode(200),
            headers,
            response.into_body().into_reader(),
            None,
            None,
        );
        if request.respond(response).is_err() {
            failure(&logs, "gateway.archive", "forward archived conversation")
        }
    });
}
fn cleanup(db: &mut Handle, home: &Path) -> Result<(), String> {
    let Some(main) = remote(db)? else {
        return Ok(());
    };
    let sessions = strings(db, "SELECT id,CAST(s.archived_seq AS TEXT) FROM sessions s LEFT
        JOIN archive_cleanup c ON s.id=c.session_id WHERE s.archived_at>0
        AND s.archived_seq=s.last_seq AND (c.archived_seq IS NULL OR c.archived_seq<s.archived_seq)", &[], 2)?;
    if sessions.is_empty() {
        return Ok(());
    }
    let addr = mesh::resolve(db)(&main).ok_or("archive Main unavailable")?;
    let client = lifecycle::local_client(Duration::from_secs(10));
    for row in sessions {
        let id = &row[0];
        if !id.starts_with("session-")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            continue;
        }
        let session = text_param(id);
        let seq = integer(row[1].parse().map_err(|_| "invalid archived sequence")?);
        let mut dir = home.to_owned();
        for part in ["network", "sessions", id, "blobs"] {
            dir.push(part);
            if dir.try_exists().map_err(|e| e.to_string())?
                && !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            {
                return Err("invalid archive directory".into());
            }
        }
        let refs = |db: &mut Handle| {
            strings(
                db,
                "SELECT sha FROM archive_blobs WHERE session_id=? ORDER BY sha",
                &[&session],
                1,
            )
        };
        let before = refs(db)?;
        let mut files = Vec::new();
        for item in &before {
            let sha = &item[0];
            if !cache::digest(sha) {
                return Err("invalid archived blob".into());
            }
            let path = dir.join(sha);
            if !lifecycle::regular(&path).map_err(|e| e.to_string())? {
                continue;
            }
            let mut response = client
                .get(format!("http://{addr}/api/sessions/{id}/blobs/{sha}/held"))
                .call()
                .map_err(|_| "archive Main unavailable")?;
            if response.status().as_u16() != 200
                || response
                    .body_mut()
                    .with_config()
                    .limit(1024)
                    .read_to_vec()
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .is_none_or(|v| v["held"] != true)
            {
                return Err("archive attachment unverified".into());
            }
            files.push((path, sha));
        }
        atomic(db, |db| {
            if remote(db)?.as_ref() != Some(&main)
                || refs(db)? != before
                || scalar(
                    db,
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?
                    AND archived_at>0 AND archived_seq=? AND archived_seq=last_seq)",
                    &[&session, &seq],
                )? == 0
            {
                return Ok(());
            }
            for (path, sha) in files {
                fs::remove_file(path).map_err(|e| e.to_string())?;
                execute(
                    db,
                    DB_EXEC,
                    &[
                        b"DELETE FROM blob_locations WHERE session_id=?
                    AND sha=? AND node_id=(SELECT node_id FROM local_node)",
                        &session,
                        &text_param(sha),
                    ],
                )?;
            }
            execute(db, DB_EXEC, &[b"INSERT INTO archive_cleanup(session_id,archived_seq)
                VALUES (?,?) ON CONFLICT(session_id) DO UPDATE SET archived_seq=excluded.archived_seq", &session, &seq])
        })?;
    }
    Ok(())
}
pub(super) fn run(db: &mut Handle, home: &Path) -> Result<(), String> {
    if !ready(db)? {
        return cleanup(db, home);
    }
    let now = state::now_ms()? * 1_000_000;
    let cutoff = now - 7 * 86400 * 1_000_000_000;
    let edits = strings(
        db,
        "SELECT a.id FROM archive_edits a JOIN sessions s
        ON s.id=json_extract(a.edit,'$.session') WHERE s.archived_at>0
        ORDER BY a.id",
        &[],
        1,
    )?;
    let sessions = strings(
        db,
        "SELECT id FROM sessions WHERE transport='acp' AND hidden=0
        AND ((archived_at=0 AND last_event_at>0 AND last_event_at<?) OR (archived_at>0
        AND EXISTS(SELECT 1 FROM conversation_events WHERE session_id=sessions.id)))
        ORDER BY last_event_at,id",
        &[&integer(cutoff)],
        1,
    )?;
    if edits.is_empty() && sessions.is_empty() {
        return Ok(());
    }
    let mut archive = open(
        home,
        scalar(
            db,
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE archived_at>0)",
            &[],
        )? == 0,
    )?;
    for edit in edits {
        for row in strings(
            db,
            "SELECT json_extract(edit,'$.session'),body FROM archive_edits WHERE id=? AND body<>''",
            &[&text_param(&edit[0])],
            2,
        )? {
            prepare(db, home, &row[0], hashes(&row[0], &row[1])?)?;
        }
        atomic(db, |db| {
            if ready(db)? {
                drain(db, &mut archive, home, &edit[0])
            } else {
                Ok(())
            }
        })?;
    }
    for session in sessions {
        let mut pending = HashSet::new();
        scan_bound_rows(
            db,
            DB_PREPARE,
            b"SELECT body FROM conversation_events WHERE session_id=?",
            &[&text_param(&session[0])],
            1,
            FRAME,
            |row| {
                pending.extend(hashes(&session[0], &db_string(row)?)?);
                Ok(true)
            },
        )?;
        prepare(db, home, &session[0], pending)?;
        atomic(db, |db| {
            if ready(db)? {
                move_session(db, &mut archive, home, &session[0], cutoff, now)
            } else {
                Ok(())
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "fails once run (skipped silently before 2026-12-21): needs a verified db pin (libs.lock), not just AGENTPACK_RUST_DB"]
    fn protects_tail_turns_and_late_edits() -> Result<(), String> {
        if std::env::var_os("AGENTPACK_RUST_DB").is_none() {
            return Ok(());
        }
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let mut db = state::bootstrap::open(home, &libraries::load_pinned("db")?)?;
        execute(&mut db,DB_EXEC,&[br#"INSERT INTO mesh_settings(key,value) SELECT 'main_node',node_id FROM local_node UNION ALL SELECT 'archive_node',node_id FROM local_node;
 INSERT INTO sessions(id,node_id,transport,last_seq,last_event_at) SELECT 's',node_id,'acp',2,1 FROM local_node;
 INSERT INTO conversation_events(session_id,seq,body) VALUES ('s',1,'{"seq":1}')"#])?;
        for step in [
            "SELECT 1",
            r#"INSERT INTO conversation_events(session_id,seq,body) VALUES ('s',2,'{"seq":2}'); UPDATE sessions SET conversation_state='working'"#,
            "UPDATE sessions SET conversation_state='needs_you'",
            "UPDATE sessions SET conversation_state='idle'; UPDATE mesh_settings
                SET value='elsewhere' WHERE key='archive_node'",
        ] {
            execute(&mut db, DB_EXEC, &[step.as_bytes()])?;
            run(&mut db, home)?;
            assert_eq!(scalar(&mut db, "SELECT archived_at FROM sessions", &[])?, 0);
        }
        execute(
            &mut db,
            DB_EXEC,
            &[b"UPDATE mesh_settings SET value=(SELECT node_id
            FROM local_node) WHERE key='archive_node'"],
        )?;
        run(&mut db, home)?;
        validate(&mut db, home, false)?;
        assert_eq!(
            scalar(&mut db, "SELECT count(*) FROM conversation_events", &[])?,
            0
        );
        assert_eq!(
            scalar(&mut db, "SELECT archived_seq FROM sessions", &[])?,
            2
        );
        let pk = br#"["s",1]"#;
        let first = clock(&mut db, &blob(pk))?.unwrap();
        let version = first["version"].as_i64().unwrap();
        for (ver, body) in [
            (version + 5, r#"{"seq":1,"text":"new"}"#),
            (version + 2, r#"{"seq":1,"text":"stale"}"#),
        ] {
            let edit=json!({"pk":B64.encode(pk),"session":"s","cl":1,"version":ver,"site":first["site"],"node":first["node"],"deleted":false}).to_string();
            let key = hex(&Sha256::digest(format!("{edit}\0{body}")));
            execute(
                &mut db,
                DB_EXEC,
                &[
                    b"INSERT INTO archive_edits(id,edit,body) VALUES(?,?,?)",
                    &text_param(&key),
                    &text_param(&edit),
                    &text_param(body),
                ],
            )?;
            run(&mut db, home)?;
            assert_eq!(
                scalar(&mut db, "SELECT count(*) FROM archive_edits", &[])?,
                0
            );
            let mut archive = open(home, false)?;
            assert_eq!(
                strings(
                    &mut archive,
                    "SELECT json_extract(body,'$.text') FROM conversation_events WHERE seq=1",
                    &[],
                    1
                )?[0][0],
                "new"
            );
        }
        Ok(())
    }
}

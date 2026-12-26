use super::*;

// Keep the SQL shared with Go and the db library's generated bootstrap policy.
macro_rules! migrations {
 ($($file:literal),+ $(,)?)=>{&[$((concat!("migrations/",$file),include_str!(concat!("../../../../db/migrations/",$file)))),+]};
}
const SCRIPTS: &[(&str, &str)] = migrations![
    "0001_init.sql",
    "0002_limits.sql",
    "0003_node_settings.sql",
    "0004_oauth.sql",
    "0005_issues.sql",
    "0006_users.sql",
    "0007_oauth_accounts.sql",
    "0008_sessions.sql",
    "0009_conversation_progress.sql",
    "0010_local_node.sql",
    "0011_replicated_state.sql",
    "0012_sessions_archived.sql",
    "0013_local_account.sql",
    "0014_account_epoch.sql",
    "0015_archive_event_clocks.sql",
    "0016_content_locations.sql",
    "0017_archive_progress.sql",
    "0018_archive_edits.sql",
    "0019_archive_blobs.sql",
    "0020_registry.sql",
    "0021_sync_clock.sql",
    "0022_sync_transfer.sql",
    "0023_session_title.sql",
    "0024_session_goal.sql",
    "0025_mcp_credentials.sql",
    "0026_session_usage.sql",
    "0027_usage_hourly.sql",
    "0028_limit_samples.sql",
    "0029_session_parent.sql",
    "0030_push.sql",
    "0031_push_replicated.sql",
    "0032_session_worktree.sql",
    "0033_omp_settings.sql",
    "0034_agent_credentials.sql",
    "0035_session_start_requests.sql",
    "0036_conversation_prompt_ids.sql",
    "0037_session_wanted_config.sql",
    "0038_agent_snapshots.sql",
    "0039_session_stop_requests.sql",
    "0040_agent_tasks.sql",
    "0041_agent_tasks_drop_remote_auth.sql",
    "0042_a2a_push_configs.sql",
    "0043_drop_a2a.sql",
    "0044_session_waiting.sql",
    "0045_sync_quarantine.sql",
    "0046_agent_credential_installs.sql",
    "0047_main_release.sql",
    "0048_conversation_event_kind.sql",
    "0049_conversation_checkpoints.sql",
    "0050_acp_session_owners.sql",
    "0051_sync_deferred.sql",
    "0052_agent_defaults.sql",
    "0053_session_replace_subagents.sql",
    "0054_session_list_indexes.sql",
    "0055_session_closed.sql",
    "0056_session_history_index.sql",
    "0057_ui_usage.sql",
    "0058_session_code_mode.sql",
    "0059_origin_log.sql",
    "0060_capture_statements.sql",
    "0061_event_capture.sql",
    "0062_git_identities.sql",
    "0063_session_project_origin.sql",
    "0064_agent_task_reply_images.sql",
    "0065_project_packs.sql",
    "0066_session_project_key_backfill.sql",
    "0067_account_incarnation.sql",
    "0068_crew.sql",
    "0069_crew_builds.sql",
    "0070_session_account_private.sql",
    "0071_session_origin.sql",
    "0072_session_family_indexes.sql",
    "0073_crew_thread_owners.sql",
    "0074_project_apps.sql",
    "0075_crew_tell_posts.sql",
    "0076_apns_event_preferences.sql",
    "0077_session_counter_capture.sql",
    "0078_sync_trim.sql",
];
const POLICY: &str = include_str!("../../../../db/src/bootstrap.sql");
fn identifier(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
fn drop_objects(db: &mut Handle, kind: &str, names: &[Vec<String>]) -> Result<(), String> {
    for name in names {
        execute(
            db,
            34,
            &[
                b"",
                b"",
                format!("DROP {kind} {}", identifier(&name[0])).as_bytes(),
            ],
        )?;
    }
    Ok(())
}
pub(super) fn event_key(raw: &[u8]) -> Result<(String, i64), String> {
    let invalid = "invalid archived event key";
    if raw.first() != Some(&2) {
        return serde_json::from_slice(raw).map_err(|_| invalid.into());
    }
    fn number(data: &[u8]) -> Option<u64> {
        if data.len() > 8 {
            return None;
        }
        Some(data.iter().fold(0, |n, b| n << 8 | u64::from(*b)))
    }
    let kind = *raw.get(1).ok_or(invalid)?;
    if kind & 7 != 3 {
        return Err(invalid.into());
    }
    let (size, rest) = raw[2..]
        .split_at_checked((kind >> 3).into())
        .ok_or(invalid)?;
    let len = number(size)
        .filter(|n| (1..=256).contains(n))
        .ok_or(invalid)?;
    let (session, rest) = rest.split_at_checked(len as usize).ok_or(invalid)?;
    let (tag, bytes) = rest.split_first().ok_or(invalid)?;
    if tag & 7 != 1 || usize::from(tag >> 3) != bytes.len() {
        return Err(invalid.into());
    }
    let seq = number(bytes).ok_or(invalid)? as i64;
    if seq <= 0 {
        return Err(invalid.into());
    }
    Ok((
        std::str::from_utf8(session).map_err(|_| invalid)?.into(),
        seq,
    ))
}
fn cutover(db: &mut Handle, seed: &str) -> Result<(), String> {
    let old = strings(db, "SELECT name FROM sqlite_schema WHERE type='table'
        AND (name GLOB '*__crsql_clock' OR name GLOB '*__crsql_pks' OR name IN ('crsql_site_id','crsql_master','crsql_db_versions','crsql_tracked_peers'))", &[], 1)?;
    let has = |s: &str| old.iter().any(|entry| entry[0] == s);
    if !has("crsql_site_id") {
        execute(db, 34, &[b"", b"seed", seed.as_bytes()])?;
        site(db)?;
        return Ok(());
    }
    if scalar(db, "SELECT count(*) FROM sync_deferred", &[])? != 0 {
        return Err(
            "finish deferred archive changes on the previous release before upgrading".into(),
        );
    }
    for key in strings(db, "SELECT hex(pk) FROM archive_event_clocks", &[], 1)? {
        let raw = unhex(&key[0])?;
        let (session, seq) = event_key(&raw)?;
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE archive_event_clocks SET pk=CAST(json_array(?,?) AS BLOB) WHERE pk=?",
                &text_param(&session),
                &integer(seq),
                &blob(&raw),
            ],
        )?;
    }
    execute(
        db,
        DB_EXEC,
        &[b"INSERT INTO sync_meta(id,site) SELECT 1,site_id
        FROM crsql_site_id WHERE ordinal=0; CREATE TEMP TABLE legacy_deletes(\"table\" TEXT
        NOT NULL,pk BLOB NOT NULL)"],
    )?;
    site(db)?;
    for entry in &old {
        let Some(table) = entry[0].strip_suffix("__crsql_clock") else {
            continue;
        };
        let pks = format!("{table}__crsql_pks");
        if !has(&pks)
            || !table
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || !seed.contains(&format!("'seed/{table}/'"))
        {
            continue;
        }
        let keys = strings(
            db,
            "SELECT name,type FROM pragma_table_info(?) WHERE pk>0 ORDER BY pk",
            &[&text_param(table)],
            2,
        )?
        .into_iter()
        .map(|row| {
            let key = format!("p.{}", identifier(&row[0]));
            if row[1].eq_ignore_ascii_case("blob") {
                format!("hex({key})")
            } else {
                key
            }
        })
        .collect::<Vec<_>>()
        .join(",");
        let sql = format!(
            "INSERT INTO legacy_deletes SELECT ?,CAST(json_array({keys}) AS BLOB)
            FROM {} c JOIN {} p ON c.key=p.__crsql_key WHERE c.col_name='-1'
            AND c.col_version%2=0",
            identifier(&entry[0]),
            identifier(&pks)
        );
        execute(db, DB_EXEC, &[sql.as_bytes(), &text_param(table)])?;
    }
    drop_objects(db, "TABLE", &old)?;
    let scripts = seed.splitn(3, '\n').nth(2).ok_or("missing seed policy")?;
    execute(db, 34, &[b"", b"seed", scripts.as_bytes()])
}
pub(crate) fn upgrade(db: &mut Handle) -> Result<(), String> {
    atomic(db, |db| {
        let current = scalar(
            db,
            "SELECT CASE WHEN count(*)=1 THEN coalesce(max(version),0) ELSE 0 END FROM schema_meta",
            &[],
        )?;
        if current < 1 {
            return Err("invalid state schema version".into());
        }
        if current > SCRIPTS.len() as i64 {
            return Err(format!(
                "unsupported state schema {current}; this host supports {}",
                SCRIPTS.len()
            ));
        }
        let current = current as usize;
        if current == SCRIPTS.len() {
            return Ok(());
        }
        let triggers = strings(
            db,
            "SELECT name FROM sqlite_schema WHERE type='trigger'
            AND (name GLOB '*__crsql_*' OR name GLOB 'crsql_site_id_*_trig')",
            &[],
            1,
        )?;
        drop_objects(db, "TRIGGER", &triggers)?;
        let header = (current as u32).to_le_bytes();
        let mut args = vec![header.as_slice()];
        for (name, sql) in &SCRIPTS[current..] {
            args.extend([name.as_bytes(), sql.as_bytes()]);
        }
        execute(db, 32, &args)?;
        let capture = POLICY
            .find("CREATE TRIGGER IF NOT EXISTS sync_local_batch")
            .ok_or("missing capture policy")?;
        let backfill = POLICY
            .find("UPDATE users SET incarnation=")
            .ok_or("missing account policy")?;
        let indexes = POLICY
            .find("DROP TRIGGER IF EXISTS crew_fts_insert")
            .ok_or("missing search policy")?;
        if current < 59 {
            cutover(db, &POLICY[..capture])?;
        }
        execute(
            db,
            33,
            &[b"", b"state", POLICY[capture..backfill].as_bytes()],
        )?;
        if current < 67 {
            execute(
                db,
                34,
                &[
                    b"",
                    b"account incarnations",
                    POLICY[backfill..indexes].as_bytes(),
                ],
            )?;
        }
        let second = POLICY
            .find("DROP TRIGGER IF EXISTS crew_items_fts_insert")
            .ok_or("missing item policy")?;
        for (table, script) in [
            ("crew_memory_fts", &POLICY[indexes..second]),
            ("crew_items_fts", &POLICY[second..]),
        ] {
            if scalar(
                db,
                "SELECT count(*) FROM sqlite_schema WHERE name=?",
                &[&text_param(table)],
            )? == 0
            {
                execute(db, 34, &[b"", table.as_bytes(), script.as_bytes()])?;
            }
        }
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE schema_meta SET version=?",
                &integer(SCRIPTS.len() as i64),
            ],
        )
    })
}
pub(super) fn restore_history(db: &mut Handle) -> Result<(), String> {
    if scalar(
        db,
        "SELECT EXISTS(SELECT 1 FROM node_settings WHERE node_id=(SELECT node_id
        FROM local_node WHERE id=1) AND key='legacy_chat_history_restored')",
        &[],
    )? != 0
    {
        return Ok(());
    }
    loop {
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE sessions SET hidden=0,closed_at=coalesce(nullif(last_used,0),ended_at)
            WHERE id IN (SELECT id FROM sessions WHERE node_id=(SELECT node_id
            FROM local_node WHERE id=1) AND hidden=1 AND transport='acp'
            AND ended_at>0 AND archived_at=0 AND EXISTS(SELECT 1
            FROM conversation_events WHERE session_id=sessions.id
            AND kind='prompt') LIMIT 128)",
            ],
        )?;
        if scalar(db, "SELECT changes()", &[])? == 0 {
            break;
        }
    }
    execute(db, DB_EXEC, &[b"INSERT OR IGNORE INTO node_settings(node_id,key,value) SELECT node_id,'legacy_chat_history_restored','1'
        FROM local_node WHERE id=1"])
}

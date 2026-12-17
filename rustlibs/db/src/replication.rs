// The two orderings use different cursors: origin sequence is portable, while
// local ingestion order is for diagnostics. Keep the result column order fixed.
macro_rules! changes {
    ($version:literal, $predicate:literal) => {
        concat!(
            r#"SELECT l."table",l.pk,l."column",l.value,l.hlc,"#,
            $version,
            ",b.origin,b.seq,l.node,l.owner,l.owner_hlc,l.op ",
            "FROM sync_batches b CROSS JOIN sync_log l ON l.batch=b.id WHERE ",
            $predicate,
            " ORDER BY ",
            $version,
            ",l.id"
        )
    };
}

pub(crate) fn statement(op: u32) -> Option<&'static str> {
    Some(match op {
        10 => "SELECT CASE WHEN count(*)=1 THEN max(version) END FROM schema_meta",
        11 => "SELECT site FROM sync_meta WHERE id=1",
        12 => "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='sync_batches'),0)",
        13 => "SELECT p.origin,p.seq FROM peer_positions p ORDER BY                (SELECT id FROM sync_batches WHERE origin=p.origin ORDER BY seq LIMIT 1),p.origin",
        14 => "SELECT coalesce((SELECT seq FROM peer_positions WHERE origin=?),0)",
        15 => changes!("b.seq", "b.origin=? AND b.seq>? AND (? IS NULL OR b.origin IS NOT ?)"),
        16 => changes!("b.id", "b.id>? AND (? IS NULL OR b.origin IS NOT ?)"),
        17 => changes!("b.seq", "b.origin=? AND b.seq=? AND (? IS NULL OR b.origin IS NOT ?)"),
        18 => changes!("b.id", "b.id=? AND (? IS NULL OR b.origin IS NOT ?)"),
        19 => "UPDATE sync_meta SET applying=? WHERE id=1",
        20 => "INSERT INTO sync_batches(origin,seq) SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM sync_batches WHERE origin=?1 AND seq=?2) RETURNING id",
        21 => r#"INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op) VALUES (?,?,?,?,?,?,?,?,?,?)"#,
        22 => "INSERT INTO peer_positions(origin,seq) VALUES (?,?) ON CONFLICT(origin) DO UPDATE SET seq=excluded.seq WHERE seq<excluded.seq",
        23 => "INSERT INTO sync_source_cursors(site,seq) VALUES (?,?) ON CONFLICT(site) DO UPDATE SET seq=excluded.seq WHERE seq<excluded.seq",
        24 => "INSERT OR IGNORE INTO sync_quarantine(peer,version,reason) VALUES (?,?,?)",
        25 => "UPDATE sync_meta SET hlc=max(hlc,?) WHERE id=1",
        26 => "INSERT INTO sync_deferred(peer,version,sessions,changes) VALUES (?,?,?,?)",
        27 => "DELETE FROM sync_deferred WHERE id=?",
        28 => "DELETE FROM sync_log WHERE batch=?",
        29 => "UPDATE sqlite_sequence SET seq=seq+1 WHERE name='sync_batches' RETURNING seq",
        30 => r#"INSERT OR IGNORE INTO sync_replayed(batch,"table","column") VALUES (?,?,?)"#,
        31 => "UPDATE event_clock SET visibility=? WHERE pk=?",
        41 => "SELECT d.id,d.peer,d.version,d.sessions,d.changes,b.id
               FROM sync_deferred d JOIN sync_batches b ON b.origin=d.peer AND b.seq=d.version ORDER BY d.id",
        52 => r#"SELECT creation.hlc,creation.node FROM main.users
               JOIN main.field_clock AS creation ON creation."table"='users' AND creation.pk=? AND creation."column"='-row'
               WHERE email=? AND incarnation='' AND 'legacy:'||hex(json_array(email,created_at))=?"#,
        53 => "SELECT clock FROM main.archive_event_clocks WHERE pk=?",
        54 => "SELECT e.body,f.hlc,f.node,f.origin FROM main.conversation_events e
               JOIN main.event_clock f ON f.pk=? AND NOT f.deleted WHERE e.session_id=? AND e.seq=?",
        55 => "SELECT EXISTS(SELECT 1 FROM main.sessions WHERE id=?
               AND node_id=(SELECT node_id FROM main.local_node WHERE id=1) AND ended_at=0
               AND conversation_state IN ('working','needs_you'))",
        56 => "SELECT CASE WHEN ?2=EXISTS(SELECT 1 FROM main.crew_memories
               WHERE id=?1 AND json_extract(state,'$.status')='forgotten') THEN ?3 ELSE ?2 END",
        58 => "SELECT coalesce((SELECT seq FROM main.peer_positions WHERE origin=?),0)<?
               OR EXISTS(SELECT 1 FROM main.sync_deferred)",
        _ => return None,
    })
}

use super::{
    bind, buf_bytes, run, sqlite3_column_bytes, sqlite3_column_int64, sqlite3_column_text,
    sqlite3_column_type, sqlite3_extended_errcode, sqlite3_get_autocommit, sqlite3_prepare_v2,
    sqlite3_reset, sqlite3_step, sqlite_error, ApBuf, Db, Statement, SQLITE_BLOB, SQLITE_DONE,
    SQLITE_INTEGER, SQLITE_NULL, SQLITE_ROW, SQLITE_TEXT,
};
use std::collections::HashMap;
use std::ptr::null_mut;

pub(crate) const ARCHIVE_JOURNAL_INSERT: &[u8] = br#"INSERT OR IGNORE INTO archive_edits(id,edit,body)
 SELECT ?1,?2,?3 WHERE NOT EXISTS(SELECT 1 FROM field_clock WHERE "table"='archive_edits'
 AND pk=CAST(json_array(?1) AS BLOB) AND "column"='-1' AND deleted)
 AND NOT EXISTS(SELECT 1 FROM sync_log WHERE "table"='archive_edits' AND pk=CAST(json_array(?1) AS BLOB) AND op='delete')"#;

pub(crate) unsafe fn complete_replay(db: *mut Db, args: &[ApBuf]) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"replay completion requires a transaction".to_vec());
    }
    let (id, fields) = args
        .split_first()
        .ok_or_else(|| b"missing deferred ID".to_vec())?;
    if fields.len() % 3 != 0 {
        return Err(b"invalid replay fields".to_vec());
    }
    run(
        db,
        statement(27).unwrap().as_bytes(),
        std::slice::from_ref(id),
        None,
    )?;
    if fields.is_empty() {
        return Ok(());
    }
    let mut stamp = [SQLITE_INTEGER; 9];
    stamp[1..].copy_from_slice(&next_replay_version(db)?.to_le_bytes());
    let version = || ApBuf {
        ptr: stamp.as_ptr().cast_mut(),
        len: stamp.len(),
    };
    let param = |buf: &ApBuf| ApBuf {
        ptr: buf.ptr,
        len: buf.len,
    };
    for field in fields.chunks_exact(3) {
        run(
            db,
            statement(30).unwrap().as_bytes(),
            &[version(), param(&field[0]), param(&field[1])],
            None,
        )?;
        if buf_bytes(&field[2]) != Some(&[SQLITE_NULL]) {
            run(
                db,
                statement(31).unwrap().as_bytes(),
                &[version(), param(&field[2])],
                None,
            )?;
        }
    }
    Ok(())
}

pub(crate) unsafe fn reconcile_replay(db: *mut Db, args: &[ApBuf]) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"replay reconciliation requires a transaction".to_vec());
    }
    let [batch, origin, seq, rejected, rest @ ..] = args else {
        return Err(b"missing replay reconciliation arguments".to_vec());
    };
    let Some(rejected) = integer(rejected)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n > 0 && n <= rest.len() && (rest.len() - n).is_multiple_of(9))
    else {
        return Err(b"invalid replay reconciliation arguments".to_vec());
    };
    let (reasons, rows) = rest.split_at(rejected);
    run(
        db,
        statement(28).unwrap().as_bytes(),
        std::slice::from_ref(batch),
        None,
    )?;
    append_log(db, batch, rows)?;
    for reason in reasons {
        let params = [origin, seq, reason].map(|arg| ApBuf {
            ptr: arg.ptr,
            len: arg.len,
        });
        run(db, statement(24).unwrap().as_bytes(), &params, None)?;
    }
    Ok(())
}

pub(crate) unsafe fn persist_batch(db: *mut Db, args: &[ApBuf]) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"batch persistence requires a transaction".to_vec());
    }
    let [batch, origin, seq, sessions, changes, rows @ ..] = args else {
        return Err(b"missing batch persistence arguments".to_vec());
    };
    if !integer(batch).is_some_and(|id| id > 0)
        || !integer(seq).is_some_and(|seq| seq > 0)
        || !matches!(buf_bytes(origin), Some([SQLITE_BLOB, bytes @ ..]) if bytes.len() == 16)
        || !rows.len().is_multiple_of(9)
    {
        return Err(b"invalid batch persistence arguments".to_vec());
    }
    let deferred = match (buf_bytes(sessions), buf_bytes(changes)) {
        (Some([SQLITE_NULL]), Some([SQLITE_NULL])) => false,
        (Some([SQLITE_TEXT, ..]), Some([SQLITE_TEXT, ..])) if !rows.is_empty() => true,
        _ => return Err(b"invalid deferred batch payload".to_vec()),
    };
    let param = |buf: &ApBuf| ApBuf {
        ptr: buf.ptr,
        len: buf.len,
    };
    if query_integer(
        db,
        b"SELECT EXISTS(SELECT 1 FROM sync_batches WHERE id=? AND origin=? AND seq=?)",
        &[batch, origin, seq].map(param),
    )? == 0
    {
        return Err(b"missing reserved replication batch".to_vec());
    }
    if deferred {
        run(
            db,
            statement(26).unwrap().as_bytes(),
            &[origin, seq, sessions, changes].map(param),
            None,
        )?;
    }
    append_log(db, batch, rows)?;
    run(
        db,
        statement(22).unwrap().as_bytes(),
        &[origin, seq].map(param),
        None,
    )
}

pub(super) enum PageTransaction {
    Idle,
    Applying { batch_open: bool },
    Finalized,
}

impl PageTransaction {
    pub(super) unsafe fn control(&mut self, db: *mut Db, action: &[u8]) -> Result<(), Vec<u8>> {
        let active = sqlite3_get_autocommit(db) == 0;
        match action {
            b"BEGIN" if !active => {
                *self = Self::Idle;
                run(db, b"BEGIN IMMEDIATE", &[], None)?;
                *self = Self::Applying { batch_open: false };
                run(db, b"UPDATE sync_meta SET applying=1 WHERE id=1", &[], None)
            }
            b"BEGIN" => Err(b"replication page requires an idle connection".to_vec()),
            b"COMMIT" if active && matches!(self, Self::Finalized) => {
                run(db, b"COMMIT", &[], None)?;
                *self = Self::Idle;
                Ok(())
            }
            b"COMMIT" => Err(b"replication page must be finalized before commit".to_vec()),
            b"ROLLBACK" => {
                if active && !matches!(self, Self::Idle) {
                    run(db, b"ROLLBACK", &[], None)?;
                }
                *self = Self::Idle;
                Ok(())
            }
            _ => Err(b"invalid replication page transaction action".to_vec()),
        }
    }

    pub(super) unsafe fn control_batch(
        &mut self,
        db: *mut Db,
        action: &[u8],
        args: &[ApBuf],
    ) -> Result<(), Vec<u8>> {
        let Self::Applying { batch_open } = self else {
            return Err(b"batch requires an applying replication page".to_vec());
        };
        if sqlite3_get_autocommit(db) != 0 {
            return Err(b"batch requires an active write transaction".to_vec());
        }
        match (action, args, *batch_open) {
            (b"BEGIN", [], false) => {
                run(db, b"SAVEPOINT apply_batch", &[], None)?;
                *batch_open = true;
                return Ok(());
            }
            (b"RELEASE", [high], true) => match integer(high) {
                Some(0) => (),
                Some(high) if high > 0 => run(db, statement(25).unwrap().as_bytes(), args, None)?,
                _ => return Err(b"invalid replication batch HLC".to_vec()),
            },
            (b"ROLLBACK", [], true) => run(db, b"ROLLBACK TO apply_batch", &[], None)?,
            _ => return Err(b"invalid replication batch transaction action".to_vec()),
        }
        run(db, b"RELEASE apply_batch", &[], None)?;
        *batch_open = false;
        Ok(())
    }
}

pub(super) unsafe fn finish_page(
    db: *mut Db,
    page: &mut PageTransaction,
    args: &[ApBuf],
) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"page finalization requires a transaction".to_vec());
    }
    if matches!(page, PageTransaction::Applying { batch_open: true }) {
        return Err(b"page finalization requires a closed batch".to_vec());
    }
    let [origin, source, next, rejected @ ..] = args else {
        return Err(b"missing page finalization arguments".to_vec());
    };
    let cursor = match integer(origin) {
        Some(0) => 23,
        Some(1) => 22,
        _ => return Err(b"invalid page cursor mode".to_vec()),
    };
    let has_source = match buf_bytes(source) {
        Some([SQLITE_NULL]) => false,
        Some([SQLITE_BLOB, bytes @ ..]) if bytes.len() == 16 => true,
        _ => return Err(b"invalid page source".to_vec()),
    };
    if !integer(next).is_some_and(|seq| seq >= 0)
        || !rejected.len().is_multiple_of(2)
        || rejected.chunks_exact(2).any(|entry| {
            integer(&entry[0]).is_none() || !matches!(buf_bytes(&entry[1]), Some([SQLITE_TEXT, ..]))
        })
    {
        return Err(b"invalid page finalization arguments".to_vec());
    }
    if has_source && !rejected.is_empty() {
        let insert = prepare_statement(db, statement(24).unwrap().as_bytes())?;
        bind(db, insert.0, 1, source, false)?;
        for entry in rejected.chunks_exact(2) {
            bind(db, insert.0, 2, &entry[0], false)?;
            bind(db, insert.0, 3, &entry[1], false)?;
            if sqlite3_step(insert.0) != SQLITE_DONE || sqlite3_reset(insert.0) != 0 {
                return Err(sqlite_error(db));
            }
        }
    }
    if has_source || cursor == 22 {
        let params = [source, next].map(|arg| ApBuf {
            ptr: arg.ptr,
            len: arg.len,
        });
        run(db, statement(cursor).unwrap().as_bytes(), &params, None)?;
    }
    run(db, b"UPDATE sync_meta SET applying=0 WHERE id=1", &[], None)?;
    if matches!(page, PageTransaction::Applying { .. }) {
        *page = PageTransaction::Finalized;
    }
    Ok(())
}

macro_rules! acknowledged {
    ($prefix:expr $(,$suffix:expr)*) => {
        concat!($prefix, "f.origin=?1 AND f.deleted AND EXISTS(SELECT 1 FROM sync_batches b
            WHERE b.id=f.version AND b.seq<=?2 AND NOT EXISTS(SELECT 1 FROM registry_peers p
            LEFT JOIN sync_peer_acks a ON a.peer=p.node_id AND a.origin=b.origin
            LEFT JOIN mesh_nodes m ON m.node_id=p.node_id AND m.site_id=b.origin
            WHERE p.mesh=1 AND p.removed=0 AND m.node_id IS NULL AND coalesce(a.seq,0)<b.seq))",
            $($suffix),*).as_bytes()
    };
}

macro_rules! obsolete_bodies {
    ($clock:literal, $predicate:literal, $table:literal) => {
        acknowledged!(
            concat!("WITH eligible AS MATERIALIZED (SELECT f.pk,f.hlc,f.node FROM ", $clock, " f WHERE "),
            $predicate, r#") DELETE FROM sync_log AS l WHERE l."table"='"#, $table,
            "' AND l.pk IN (SELECT pk FROM eligible) AND l.op IN ('seed','insert','update')
             AND EXISTS(SELECT 1 FROM eligible f WHERE l.pk=f.pk AND (l.hlc,l.node)<=(f.hlc,f.node))"
        )
    };
}

pub(super) unsafe fn collect_tombstones(db: *mut Db, args: &[ApBuf]) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"tombstone collection requires a transaction".to_vec());
    }
    let [peer, origin, seq] = args else {
        return Err(b"invalid tombstone collection arguments".to_vec());
    };
    if !matches!(buf_bytes(origin), Some([SQLITE_NULL] | [SQLITE_BLOB, ..]))
        || integer(seq).is_none()
    {
        return Err(b"invalid tombstone collection position".to_vec());
    }
    match buf_bytes(peer) {
        Some([SQLITE_NULL]) => (),
        Some([SQLITE_TEXT, ..]) => run(
            db,
            b"INSERT INTO sync_peer_acks(peer,origin,seq) VALUES (?,?,?)
            ON CONFLICT(peer,origin) DO UPDATE SET seq=excluded.seq WHERE seq<excluded.seq",
            args,
            None,
        )?,
        _ => return Err(b"invalid acknowledging peer".to_vec()),
    }
    let position = [origin, seq].map(|arg| ApBuf {
        ptr: arg.ptr,
        len: arg.len,
    });
    for sql in [
        obsolete_bodies!("event_clock", "", "conversation_events"),
        obsolete_bodies!(
            "field_clock",
            r#" AND f."table"='archive_edits' AND f."column"='-1'"#,
            "archive_edits"
        ),
        acknowledged!("DELETE FROM event_clock AS f WHERE "),
        acknowledged!(r#"DELETE FROM field_clock AS f WHERE f."column"='-1' AND "#),
    ] {
        run(db, sql, &position, None)?;
    }
    Ok(())
}

unsafe fn append_log(db: *mut Db, batch: &ApBuf, rows: &[ApBuf]) -> Result<(), Vec<u8>> {
    if rows.is_empty() {
        return Ok(());
    }
    let insert = prepare_statement(db, statement(21).unwrap().as_bytes())?;
    bind(db, insert.0, 1, batch, false)?;
    for row in rows.chunks_exact(9) {
        for (i, arg) in row.iter().enumerate() {
            bind(db, insert.0, i as i32 + 2, arg, false)?;
        }
        if sqlite3_step(insert.0) != SQLITE_DONE || sqlite3_reset(insert.0) != 0 {
            return Err(sqlite_error(db));
        }
    }
    Ok(())
}

unsafe fn next_replay_version(db: *mut Db) -> Result<i64, Vec<u8>> {
    let sql = statement(29).unwrap();
    query_integer(db, sql.as_bytes(), &[])
}

unsafe fn prepare_statement(db: *mut Db, sql: &[u8]) -> Result<Statement, Vec<u8>> {
    let mut stmt = null_mut();
    if sqlite3_prepare_v2(
        db,
        sql.as_ptr().cast(),
        sql.len() as i32,
        &mut stmt,
        null_mut(),
    ) != 0
    {
        return Err(sqlite_error(db));
    }
    if stmt.is_null() {
        return Err(b"missing replication query".to_vec());
    }
    Ok(Statement(stmt))
}

unsafe fn prepare_query(db: *mut Db, sql: &[u8], args: &[ApBuf]) -> Result<Statement, Vec<u8>> {
    let stmt = prepare_statement(db, sql)?;
    if args.len() != super::sqlite3_bind_parameter_count(stmt.0) as usize {
        return Err(b"incorrect replication query parameter count".to_vec());
    }
    for (i, arg) in args.iter().enumerate() {
        bind(db, stmt.0, i as i32 + 1, arg, false)?;
    }
    Ok(stmt)
}

pub(super) unsafe fn query_integer(
    db: *mut Db,
    sql: &[u8],
    args: &[ApBuf],
) -> Result<i64, Vec<u8>> {
    let stmt = prepare_query(db, sql, args)?;
    match sqlite3_step(stmt.0) {
        SQLITE_ROW => (),
        SQLITE_DONE => return Err(b"missing replication query result".to_vec()),
        _ => return Err(sqlite_error(db)),
    }
    let version = sqlite3_column_int64(stmt.0, 0);
    if sqlite3_step(stmt.0) != SQLITE_DONE {
        return Err(sqlite_error(db));
    }
    Ok(version)
}

pub(crate) unsafe fn apply_event(
    db: *mut Db,
    decision: &[u8],
    input: &[ApBuf],
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"event apply requires a transaction".to_vec());
    }
    if !matches!(input.len(), 15 | 16) {
        return Err(b"invalid event apply arguments".to_vec());
    }
    let body = buf_bytes(&input[0]).ok_or_else(|| b"missing event mutation SQL".to_vec())?;
    let clock = buf_bytes(&input[1]).ok_or_else(|| b"missing event clock SQL".to_vec())?;
    let (decision_args, writes) = input[2..].split_at(5);
    let (body_args, clock_args) = writes.split_at(writes.len() - 6);
    apply_event_sql(
        db,
        (decision, decision_args),
        (body, body_args),
        (clock, clock_args),
        result,
    )
}

// A collected clock still has its immutable delete in the relay log. The
// caller verifies archive proofs before asking the library to prune a row.
const EVENT_DECISION: &[u8] = br#"SELECT coalesce(
    (SELECT (hlc,node)<(?2,?3) OR (hlc,node)=(?2,?3) AND version=?4 FROM event_clock WHERE pk=?1),
    (SELECT (hlc,node)<(?2,?3) OR (hlc,node)=(?2,?3) AND ?4=0 FROM sync_log
     WHERE "table"='conversation_events' AND pk=?1 AND op IN ('delete','seed_delete') ORDER BY hlc DESC,node DESC LIMIT 1),
    (0,'')<(?2,?3) OR (0,'')=(?2,?3) AND ?4=0) OR ?5"#;
const EVENT_DELETE: &[u8] = b"DELETE FROM conversation_events WHERE session_id=? AND seq=?";
const EVENT_PUT: &[u8] = b"INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)
    ON CONFLICT(session_id,seq) DO UPDATE SET body=excluded.body";
const EVENT_CLOCK: &[u8] =
    b"INSERT INTO event_clock(pk,hlc,node,origin,version,deleted) VALUES (?,?,?,?,?,?)
    ON CONFLICT(pk) DO UPDATE SET hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,
    version=excluded.version,visibility=0,deleted=excluded.deleted";

pub(crate) unsafe fn apply_typed_event(
    db: *mut Db,
    mode: &[u8],
    input: &[ApBuf],
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"event apply requires a transaction".to_vec());
    }
    let [pk, hlc, node, origin, version, _, _, body @ ..] = input else {
        return Err(b"invalid event apply arguments".to_vec());
    };
    let mutation = match (mode, body.len()) {
        (b"put", 1) => EVENT_PUT,
        (b"delete" | b"prune", 0) => EVENT_DELETE,
        _ => return Err(b"invalid event apply mode or body".to_vec()),
    };
    let param = |buf: &ApBuf| ApBuf {
        ptr: buf.ptr,
        len: buf.len,
    };
    let mut prune = [0; 9];
    prune[..2].copy_from_slice(&[SQLITE_INTEGER, u8::from(mode == b"prune")]);
    let prune = ApBuf {
        ptr: prune.as_mut_ptr(),
        len: prune.len(),
    };
    let mut deleted = [0; 9];
    deleted[..2].copy_from_slice(&[SQLITE_INTEGER, u8::from(mode != b"put")]);
    let deleted = ApBuf {
        ptr: deleted.as_mut_ptr(),
        len: deleted.len(),
    };
    apply_event_sql(
        db,
        (EVENT_DECISION, &[pk, hlc, node, version, &prune].map(param)),
        (mutation, &input[5..]),
        (
            EVENT_CLOCK,
            &[pk, hlc, node, origin, version, &deleted].map(param),
        ),
        result,
    )
}

unsafe fn apply_event_sql(
    db: *mut Db,
    decision: (&[u8], &[ApBuf]),
    body: (&[u8], &[ApBuf]),
    clock: (&[u8], &[ApBuf]),
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    let accepted = query_integer(db, decision.0, decision.1)? != 0;
    if accepted {
        run(db, body.0, body.1, None)?;
        run(db, clock.0, clock.1, None)?;
    }
    result.push(accepted as u8);
    Ok(())
}

const FIELD_CLOCK: &[u8] = br#"INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
    VALUES (?,?,?,?,?,?,?,?,?) ON CONFLICT("table",pk,"column") DO UPDATE SET
    hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted"#;
const REGISTRY_VERSION: &[u8] = br#"INSERT INTO sync_table_versions("table",version) VALUES (?,?)
    ON CONFLICT("table") DO UPDATE SET version=version+1"#;

pub(super) unsafe fn resolve_field_conflict(
    db: *mut Db,
    input: &[ApBuf],
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    use super::conflict::{decide_field, Stamp};

    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"field conflict requires a transaction".to_vec());
    }
    let [table, pk, column, hlc, node, version, revision, effective_hlc, effective_node] = input
    else {
        return Err(b"invalid field conflict arguments".to_vec());
    };
    if !matches!(buf_bytes(pk), Some([SQLITE_BLOB, _, ..]))
        || ![table, column]
            .iter()
            .all(|arg| matches!(buf_bytes(arg), Some([SQLITE_TEXT, _, ..])))
    {
        return Err(b"invalid field conflict key".to_vec());
    }
    let numeric = |arg| integer(arg).ok_or_else(|| b"invalid field conflict stamp".to_vec());
    let node_bytes = |arg| match buf_bytes(arg) {
        Some([SQLITE_TEXT, bytes @ ..]) => Ok(bytes),
        _ => Err(b"invalid field conflict node".to_vec()),
    };
    let incoming = Stamp {
        hlc: numeric(hlc)?,
        node: node_bytes(node)?,
        version: numeric(version)?,
    };
    let incoming_revision = numeric(revision)?;
    let effective = (numeric(effective_hlc)?, node_bytes(effective_node)?);
    let clocks = prepare_query(
        db,
        br#"SELECT c.hlc,c.node,c.version,c.revision,c.deleted,t.hlc,t.node,t.version,t.deleted
            FROM (SELECT 1) LEFT JOIN main.field_clock c ON c."table"=?1 AND c.pk=?2 AND c."column"=?3
            LEFT JOIN main.field_clock t ON t."table"=?1 AND t.pk=?2 AND t."column"='-1'"#,
        &input[..3],
    )?;
    if sqlite3_step(clocks.0) != SQLITE_ROW {
        return Err(sqlite_error(db));
    }
    for column in [0, 2, 3, 4, 5, 7, 8] {
        if !matches!(
            sqlite3_column_type(clocks.0, column) as u8,
            SQLITE_INTEGER | SQLITE_NULL
        ) {
            return Err(b"invalid stored field clock".to_vec());
        }
    }
    let stamp = |offset| Stamp {
        hlc: sqlite3_column_int64(clocks.0, offset),
        node: conflict_node(&clocks, offset + 1),
        version: sqlite3_column_int64(clocks.0, offset + 2),
    };
    let current = stamp(0);
    let row = stamp(5);
    let was_deleted = sqlite3_column_int64(clocks.0, 8);
    if !matches!(was_deleted, 0 | 1) || !matches!(sqlite3_column_int64(clocks.0, 4), 0 | 1) {
        return Err(b"invalid stored field deletion flag".to_vec());
    }
    let immutable;
    let tombstone = if row.hlc == 0 {
        // A collected clock still has its immutable delete in the relay log.
        immutable = prepare_query(
            db,
            br#"SELECT hlc,node FROM main.sync_log WHERE "table"=? AND pk=? AND op IN ('delete','seed_delete')
                ORDER BY hlc DESC,node DESC LIMIT 1"#,
            &input[..2],
        )?;
        match sqlite3_step(immutable.0) {
            SQLITE_ROW if sqlite3_column_type(immutable.0, 0) as u8 == SQLITE_INTEGER => {
                Some(Stamp {
                    hlc: sqlite3_column_int64(immutable.0, 0),
                    node: conflict_node(&immutable, 1),
                    version: row.version,
                })
            }
            SQLITE_ROW => return Err(b"invalid immutable field clock".to_vec()),
            SQLITE_DONE => (was_deleted == 1).then_some(row),
            _ => return Err(sqlite_error(db)),
        }
    } else {
        (was_deleted == 1).then_some(row)
    };
    result.push(decide_field(
        current,
        sqlite3_column_int64(clocks.0, 3),
        tombstone,
        incoming,
        incoming_revision,
        effective,
    ));
    Ok(())
}

unsafe fn conflict_node(stmt: &Statement, column: i32) -> &[u8] {
    let text = sqlite3_column_text(stmt.0, column);
    if text.is_null() {
        return &[];
    }
    std::slice::from_raw_parts(text, sqlite3_column_bytes(stmt.0, column) as usize)
}

pub(super) unsafe fn resolve_session_owner(
    db: *mut Db,
    input: &[ApBuf],
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"session ownership requires a transaction".to_vec());
    }
    let [id, owner, seen, change, insert] = input else {
        return Err(b"invalid session ownership arguments".to_vec());
    };
    let Some([SQLITE_TEXT, claimed_owner @ ..]) = buf_bytes(owner) else {
        return Err(b"invalid claimed session owner".to_vec());
    };
    if id.len > i32::MAX as usize
        || owner.len > i32::MAX as usize
        || (!matches!(buf_bytes(id), Some([SQLITE_TEXT, ..])) && integer(id).is_none())
    {
        return Err(b"invalid session ownership key".to_vec());
    }
    let (Some(seen_hlc), Some(change_hlc), Some(insert @ (0 | 1))) =
        (integer(seen), integer(change), integer(insert))
    else {
        return Err(b"invalid session ownership facts".to_vec());
    };
    let current = prepare_query(
        db,
        br#"SELECT s.node_id,coalesce(f.hlc,0) FROM main.sessions s LEFT JOIN main.field_clock f
            ON f."table"='sessions' AND f.pk=CAST(json_array(s.id) AS BLOB) AND f."column"='node_id' WHERE s.id=?"#,
        &input[..1],
    )?;
    let (recorded_owner, owner_hlc): (&[u8], i64) = match sqlite3_step(current.0) {
        SQLITE_DONE => (&[], 0),
        SQLITE_ROW => {
            if sqlite3_column_type(current.0, 1) as u8 != SQLITE_INTEGER {
                return Err(b"invalid stored session owner clock".to_vec());
            }
            let text = sqlite3_column_text(current.0, 0);
            if text.is_null() {
                return Err(sqlite_error(db));
            }
            (
                std::slice::from_raw_parts(text, sqlite3_column_bytes(current.0, 0) as usize),
                sqlite3_column_int64(current.0, 1),
            )
        }
        _ => return Err(sqlite_error(db)),
    };
    let flags = u32::from(recorded_owner == claimed_owner)
        | u32::from(recorded_owner.is_empty()) << 1
        | (insert as u32) << 2;
    let decision = super::conflict::ap_db_session_owner(flags, owner_hlc, seen_hlc, change_hlc);
    drop(current);
    let decision = if decision == 3 {
        // The wire key uses the incoming value, including legacy numeric IDs.
        query_integer(
            db,
            br#"SELECT EXISTS(SELECT 1 FROM main.sync_log WHERE "table"='sessions'
                AND pk=CAST(json_array(?) AS BLOB) AND "column"='node_id' AND hlc=? AND value=?)"#,
            &[arg_ref(id), arg_ref(seen), arg_ref(owner)],
        )? as u8
    } else {
        decision as u8
    };
    result.push(decision);
    Ok(())
}

pub(super) unsafe fn resolve_crew_thread_owner(
    db: *mut Db,
    input: &[ApBuf],
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"Crew thread ownership requires a transaction".to_vec());
    }
    let [id, pk, node, origin, op, owner_hlc] = input else {
        return Err(b"invalid Crew thread ownership arguments".to_vec());
    };
    if input.iter().any(|arg| arg.len > i32::MAX as usize)
        || (!matches!(buf_bytes(id), Some([SQLITE_TEXT, ..])) && integer(id).is_none())
        || !matches!(buf_bytes(pk), Some([SQLITE_BLOB, _, ..]))
        || !matches!(buf_bytes(node), Some([SQLITE_TEXT, _, ..]))
        || !matches!(buf_bytes(origin), Some([SQLITE_BLOB, site @ ..]) if site.len() == 16)
        || !matches!(buf_bytes(op), Some([SQLITE_TEXT, ..]))
        || integer(owner_hlc).is_none()
    {
        return Err(b"invalid Crew thread ownership facts".to_vec());
    }
    // The historical proof uses the original wire key, even if it is noncanonical.
    let allowed = query_integer(
        db,
        br#"SELECT coalesce((SELECT CASE
            WHEN CAST(t.node_id AS TEXT) IN ('',?3,'site:'||lower(hex(?4))) THEN 1
            WHEN ?5='update' AND ?6=0 THEN EXISTS(SELECT 1 FROM main.sync_log
                WHERE "table"='crew_threads' AND pk=?2 AND "column"='node_id'
                 AND value=CAST(t.node_id AS TEXT) AND op='update' AND owner_hlc=0)
            ELSE 0 END FROM main.crew_threads t WHERE t.id=?1),1)"#,
        input,
    )?;
    result.push(allowed as u8);
    Ok(())
}

// The caller rolls back its page if clock or registry bookkeeping fails.
// A rejected row statement made no changes, so it can be quarantined instead.
pub(crate) unsafe fn apply_field(
    db: *mut Db,
    row_sql: &[u8],
    input: &[ApBuf],
    reset_sql: &mut Vec<u8>,
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"field mutation requires a transaction".to_vec());
    }
    let (clock, row) = input
        .split_at_checked(9)
        .ok_or_else(|| b"missing field clock arguments".to_vec())?;
    let written = match integer(&clock[8]) {
        Some(0) => write_row(db, row_sql, row)?,
        Some(1) => apply_legacy_delete(db, row_sql, &clock[..2], row, reset_sql)?,
        _ => return Err(b"invalid field deletion flag".to_vec()),
    };
    finish_field(db, clock, written, result)
}

pub(crate) unsafe fn apply_typed_field(
    db: *mut Db,
    mode: &[u8],
    input: &[ApBuf],
    page: &PageTransaction,
    schemas: &mut FieldSchemas,
    reset_sql: &mut Vec<u8>,
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"field mutation requires a transaction".to_vec());
    }
    let [table, pk, column, hlc, node, origin, version, revision, row @ ..] = input else {
        return Err(b"missing field clock arguments".to_vec());
    };
    let table_name = std::str::from_utf8(field_text(table)?)
        .map_err(|_| b"invalid replicated table name".to_vec())?;
    let field = field_text(column)?;
    let deleted = match (mode, field) {
        (b"delete", b"-1") => true,
        (b"put", field) if field != b"-1" => false,
        _ => return Err(b"invalid typed field mode or column".to_vec()),
    };
    if !matches!(buf_bytes(pk), Some([SQLITE_BLOB, _, ..]))
        || !matches!(buf_bytes(origin), Some([SQLITE_BLOB, origin @ ..]) if origin.len() == 16)
        || !matches!(buf_bytes(node), Some([SQLITE_TEXT, _, ..]))
        || ![hlc, version, revision]
            .into_iter()
            .all(|arg| integer(arg).is_some())
    {
        return Err(b"invalid typed field clock arguments".to_vec());
    }

    match page {
        PageTransaction::Idle
            if query_integer(db, b"SELECT applying FROM sync_meta WHERE id=1", &[])? != 1 =>
        {
            return Err(b"field mutation requires paused capture".to_vec());
        }
        PageTransaction::Finalized => {
            return Err(b"field mutation after page finalization".to_vec())
        }
        _ => (),
    }
    let schema = schemas.get(db, table, table_name)?;
    let has_value = !deleted && field != b"-row";
    if row.len() != schema.blob_keys.len() + usize::from(has_value) {
        return Err(b"invalid replicated row arguments".to_vec());
    }
    if !schema.blob_keys.iter().zip(row).all(|(&blob, arg)| {
        matches!(
            (blob, buf_bytes(arg)),
            (true, Some([SQLITE_BLOB, ..])) | (false, Some([SQLITE_TEXT | SQLITE_INTEGER, ..]))
        )
    }) {
        return Err(b"invalid replicated primary key value".to_vec());
    }
    let written = if deleted {
        let mutation = DeleteField {
            sql: schema.delete.as_bytes(),
            reset: schema.reset.as_bytes(),
            predicate: schema.predicate.as_bytes(),
            keys: row,
            stamp: [table, pk, hlc, node].map(arg_ref),
            prune: false,
        };
        delete_field(db, mutation, reset_sql, |column| {
            Ok(schema.columns.get(column).map(|sql| sql.reset.as_bytes()))
        })?
    } else {
        let sql = if has_value {
            &schema
                .columns
                .get(field)
                .ok_or_else(|| b"unknown replicated field".to_vec())?
                .put
        } else {
            &schema.marker
        };
        write_row(db, sql.as_bytes(), row)?
    };
    let deleted = [SQLITE_INTEGER, u8::from(deleted), 0, 0, 0, 0, 0, 0, 0];
    let deleted = ApBuf {
        ptr: deleted.as_ptr().cast_mut(),
        len: deleted.len(),
    };
    let clock = [
        table, pk, column, hlc, node, origin, version, revision, &deleted,
    ]
    .map(arg_ref);
    finish_field(db, &clock, written, result)
}

#[derive(Default)]
pub(super) struct FieldSchemas {
    version: Option<i32>,
    tables: HashMap<String, FieldSchema>,
}

impl FieldSchemas {
    pub(super) fn invalidate(&mut self) {
        self.version = None;
    }

    unsafe fn get(
        &mut self,
        db: *mut Db,
        table: &ApBuf,
        name: &str,
    ) -> Result<&FieldSchema, Vec<u8>> {
        // The writer transaction pins the schema read by this statement.
        let version = query_integer(db, b"PRAGMA main.schema_version", &[])? as i32;
        if self.version != Some(version) {
            self.tables.clear();
            self.version = Some(version);
        }
        if !self.tables.contains_key(name) {
            self.tables
                .insert(name.to_owned(), FieldSchema::read(db, table, name)?);
        }
        Ok(&self.tables[name])
    }
}

struct FieldSchema {
    blob_keys: Vec<bool>,
    marker: String,
    delete: String,
    reset: String,
    predicate: String,
    columns: HashMap<Vec<u8>, FieldColumn>,
}

struct FieldColumn {
    put: String,
    reset: String,
}

impl FieldSchema {
    unsafe fn read(db: *mut Db, table: &ApBuf, table_name: &str) -> Result<Self, Vec<u8>> {
        let stmt = prepare_query(
            db,
            br#"SELECT name,pk,coalesce(dflt_value,'NULL'),upper(type)='BLOB' FROM pragma_table_info(?1,'main')
               WHERE ?1<>'conversation_events' AND EXISTS(SELECT 1 FROM main.sqlite_schema
               WHERE type='trigger' AND tbl_name=?1 AND name='sync_capture_'||?1||'_insert') ORDER BY pk,name"#,
            std::slice::from_ref(table),
        )?;
        let mut keys = Vec::new();
        let mut blob_keys = Vec::new();
        let mut columns = Vec::new();
        loop {
            match sqlite3_step(stmt.0) {
                SQLITE_DONE => break,
                SQLITE_ROW => (),
                _ => return Err(sqlite_error(db)),
            }
            let name = schema_text(stmt.0, 0)?;
            if sqlite3_column_int64(stmt.0, 1) != 0 {
                keys.push(field_ident(&name));
                blob_keys.push(sqlite3_column_int64(stmt.0, 3) != 0);
            } else {
                columns.push((name, schema_text(stmt.0, 2)?));
            }
        }
        if keys.is_empty() {
            return Err(b"unknown replicated table or missing primary key".to_vec());
        }
        let table_sql = field_ident(table_name);
        let predicate = keys
            .iter()
            .map(|name| format!("{name}=?"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let predicate = format!(" WHERE {predicate}");
        let marks = "?,".repeat(keys.len() - 1);
        let keys = keys.join(",");
        let insert = format!("INSERT INTO main.{table_sql}");
        let marker = format!("{insert}({keys}) VALUES ({marks}?) ON CONFLICT DO NOTHING");
        let columns = columns.into_iter().map(|(name, default)| {
            let ident = field_ident(&name);
            let put = format!("{insert}({keys},{ident}) VALUES ({marks}?,?) ON CONFLICT DO UPDATE SET {ident}=excluded.{ident}");
            (name.into_bytes(), FieldColumn { put, reset: format!("{ident}={default}") })
        }).collect();
        Ok(Self {
            blob_keys,
            marker,
            delete: format!("DELETE FROM main.{table_sql}{predicate}"),
            reset: format!("UPDATE main.{table_sql} SET "),
            predicate,
            columns,
        })
    }
}

fn arg_ref(arg: &ApBuf) -> ApBuf {
    ApBuf {
        ptr: arg.ptr,
        len: arg.len,
    }
}

unsafe fn schema_text(stmt: *mut super::Stmt, index: i32) -> Result<String, Vec<u8>> {
    let text = sqlite3_column_text(stmt, index);
    if text.is_null() {
        return Err(b"missing replicated schema column".to_vec());
    }
    let bytes = std::slice::from_raw_parts(text, sqlite3_column_bytes(stmt, index) as usize);
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| b"invalid replicated schema text".to_vec())
}

fn field_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

unsafe fn finish_field(
    db: *mut Db,
    clock: &[ApBuf],
    written: bool,
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    if !written {
        result.push(1);
        return Ok(());
    }
    run(db, FIELD_CLOCK, clock, None)?;
    if field_text(&clock[0])?.starts_with(b"registry_") {
        run(
            db,
            REGISTRY_VERSION,
            &[&clock[0], &clock[6]].map(arg_ref),
            None,
        )?;
    }
    Ok(())
}

unsafe fn write_row(db: *mut Db, sql: &[u8], args: &[ApBuf]) -> Result<bool, Vec<u8>> {
    const CONSTRAINT: i32 = 19;
    match run(db, sql, args, None) {
        Ok(()) => Ok(true),
        Err(_)
            if sqlite3_extended_errcode(db) & 255 == CONSTRAINT
                && sqlite3_get_autocommit(db) == 0 =>
        {
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

macro_rules! delete_clocks {
    ($prefix:literal, $($suffix:literal),*) => {
        concat!($prefix, r#" WHERE "table"=? AND pk=? AND "column"<>'-1'"#, $($suffix),*).as_bytes()
    };
}

unsafe fn apply_legacy_delete(
    db: *mut Db,
    delete_row: &[u8],
    key: &[ApBuf],
    input: &[ApBuf],
    update: &mut Vec<u8>,
) -> Result<bool, Vec<u8>> {
    let [reset, predicate, prune, key_count, hlc, node, rest @ ..] = input else {
        return Err(b"missing row deletion arguments".to_vec());
    };
    let prune = match integer(prune) {
        Some(0) => false,
        Some(1) => true,
        _ => return Err(b"invalid prune mode".to_vec()),
    };
    let key_count = integer(key_count)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n > 0 && n <= rest.len() && (rest.len() - n) % 2 == 0)
        .ok_or_else(|| b"invalid row deletion keys or defaults".to_vec())?;
    let (keys, defaults) = rest.split_at(key_count);
    let mutation = DeleteField {
        sql: delete_row,
        reset: field_text(reset)?,
        predicate: field_text(predicate)?,
        stamp: [&key[0], &key[1], hlc, node].map(arg_ref),
        keys,
        prune,
    };
    delete_field(db, mutation, update, |column| {
        for pair in defaults.chunks_exact(2) {
            if field_text(&pair[0])? == column {
                return field_text(&pair[1]).map(Some);
            }
        }
        Ok(None)
    })
}

struct DeleteField<'a> {
    sql: &'a [u8],
    reset: &'a [u8],
    predicate: &'a [u8],
    keys: &'a [ApBuf],
    stamp: [ApBuf; 4],
    prune: bool,
}

// Stored clock names select assignments without entering the SQL text.
unsafe fn delete_field<'a>(
    db: *mut Db,
    mutation: DeleteField<'_>,
    update: &mut Vec<u8>,
    assignment: impl Fn(&[u8]) -> Result<Option<&'a [u8]>, Vec<u8>>,
) -> Result<bool, Vec<u8>> {
    let DeleteField {
        sql,
        reset,
        predicate,
        keys,
        stamp,
        prune,
    } = mutation;
    let key = &stamp[..2];
    let has_newer = delete_clocks!(
        "SELECT EXISTS(SELECT 1 FROM field_clock",
        " AND (hlc,node)>(?,?))"
    );
    if prune || query_integer(db, has_newer, &stamp)? == 0 {
        if !write_row(db, sql, keys)? {
            return Ok(false);
        }
        run(db, delete_clocks!("DELETE FROM field_clock", ""), key, None)?;
        return Ok(true);
    }
    let stmt = prepare_query(
        db,
        delete_clocks!(
            r#"SELECT "column" FROM field_clock"#,
            " AND (hlc,node)<=(?,?)"
        ),
        &stamp,
    )?;
    update.clear();
    loop {
        match sqlite3_step(stmt.0) {
            SQLITE_DONE => break,
            SQLITE_ROW => (),
            _ => return Err(sqlite_error(db)),
        }
        let column = sqlite3_column_text(stmt.0, 0);
        if column.is_null() {
            return Err(b"missing row deletion field name".to_vec());
        }
        let column = std::slice::from_raw_parts(column, sqlite3_column_bytes(stmt.0, 0) as usize);
        if let Some(assignment) = assignment(column)? {
            update.extend(if update.is_empty() { reset } else { b"," });
            update.extend(assignment);
        }
    }
    drop(stmt);
    if !update.is_empty() {
        update.extend(predicate);
        if !write_row(db, update, keys)? {
            return Ok(false);
        }
    }
    run(
        db,
        delete_clocks!("DELETE FROM field_clock", " AND (hlc,node)<=(?,?)"),
        &stamp,
        None,
    )?;
    Ok(true)
}

unsafe fn field_text(arg: &ApBuf) -> Result<&[u8], Vec<u8>> {
    match buf_bytes(arg) {
        Some([SQLITE_TEXT, bytes @ ..]) if !bytes.contains(&0) => Ok(bytes),
        _ => Err(b"invalid row deletion text".to_vec()),
    }
}

unsafe fn integer(arg: &ApBuf) -> Option<i64> {
    match buf_bytes(arg) {
        Some([SQLITE_INTEGER, bytes @ ..]) => bytes.try_into().ok().map(i64::from_le_bytes),
        _ => None,
    }
}

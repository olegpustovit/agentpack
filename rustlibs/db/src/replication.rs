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
        _ => return None,
    })
}

use super::{
    bind, buf_bytes, run, sqlite3_column_int64, sqlite3_get_autocommit, sqlite3_prepare_v2,
    sqlite3_step, sqlite_error, ApBuf, Db, Statement, SQLITE_DONE, SQLITE_INTEGER, SQLITE_NULL,
    SQLITE_ROW,
};
use std::ptr::null_mut;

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

unsafe fn next_replay_version(db: *mut Db) -> Result<i64, Vec<u8>> {
    let sql = statement(29).unwrap();
    query_integer(db, sql.as_bytes(), &[])
}

unsafe fn query_integer(db: *mut Db, sql: &[u8], args: &[ApBuf]) -> Result<i64, Vec<u8>> {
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
    let stmt = Statement(stmt);
    for (i, arg) in args.iter().enumerate() {
        bind(db, stmt.0, i as i32 + 1, arg, false)?;
    }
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
    let accepted = query_integer(db, decision, decision_args)? != 0;
    if accepted {
        run(db, body, body_args, None)?;
        run(db, clock, clock_args, None)?;
    }
    result.reserve_exact(1);
    result.push(accepted as u8);
    Ok(())
}

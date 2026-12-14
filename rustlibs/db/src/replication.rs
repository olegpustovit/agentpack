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

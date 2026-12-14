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

pub(crate) fn query(op: u32) -> Option<&'static str> {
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
        _ => return None,
    })
}
